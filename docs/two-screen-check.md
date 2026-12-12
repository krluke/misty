# 2画面 実機検証チェックリスト

出力別オーバーレイ (`Nexus.setOverlayFor`)、fractional scale、import
ホットリロードに加え、P0修正後の **multi-output座標・session-lock・
pointer-constraints・output-management・page-flip timing** を実機 (DRM) で
確認する手順です。

- 対象: 2台目のモニターを接続した DRM 実機 (i915/AMD、TTY から起動)
- 対応済み: `c6f95ce` (出力別overlay) / `5d9f09d` (出力別描画状態・scale修正・importホットリロード)
- P0自動回帰は debug build/check/test で行います。この実機確認も release
  buildは使わず、**debug build**のDRMバイナリを使います
- 例外: **実IME (external IME) の入力・auto-repeat視認確認だけはrelease build**
  を使います。debug buildのCPU scene render遅延でIME内部auto-repeatが
  誤発火し、routing不具合と誤診するためです
  (`cargo build --locked --release --features drm` → `target/release/nexus-compositor`)

---

## 0. 実機へ反映

開発機 (`/home/krluke/Personal/Compositor`) から:

```bash
cd /home/krluke/Personal/Compositor
# 実機の `deployed` branchへ、確定済みcommitを反映する。bundle経由なので
# GitHub認証に依存せず、remoteの未追跡ファイルも削除しない。
# `main`は作業中にmoveし得るため、bundle前に確定commitと照合する。
# 未コミット変更と未追跡ファイルはgit bundleに含まれない。
DEPLOY_COMMIT="${DEPLOY_COMMIT:?set DEPLOY_COMMIT to the target commit SHA}"
test "$(git rev-parse refs/heads/main)" = "$DEPLOY_COMMIT"
git bundle create /tmp/opencode/nexus-main.bundle refs/heads/main
scp /tmp/opencode/nexus-main.bundle luke@192.168.3.3:/tmp/nexus-main.bundle
ssh luke@192.168.3.3 'cd /home/luke/Compositor && \
  git fetch /tmp/nexus-main.bundle main && git reset --hard FETCH_HEAD && \
  rm -f /tmp/nexus-main.bundle'
rm -f /tmp/opencode/nexus-main.bundle
```

> `git reset --hard` はtracked変更を同期するための操作です。実行前に
> `ssh luke@192.168.3.3 'cd /home/luke/Compositor && git status --short'` で
> tracked変更がないことを確認してください。`??` として表示されるユーザー所有の
> 未追跡ファイルは、同期対象のtracked pathと衝突しない限り削除せず、反映後も
> `git status --short` で残っていることを確認します。

実機で:

```bash
ssh luke@192.168.3.3
cd ~/Compositor
nix develop -c cargo build --locked --features drm --bin nexus-compositor
# P0 protocol回帰clientもdebugでビルドする
nix develop -c cargo build --locked --examples
```

生成物は `target/debug/nexus-compositor` と `target/debug/examples/*` です。
release buildはP0 protocol検証では使用しません。実IMEの入力・auto-repeat
視認確認だけは `nix develop -c cargo build --locked --release --features drm`
の `target/release/nexus-compositor` を使います。

## 1. 2台目のモニターを接続する

- ケーブルの刺し口と接続された connector を確認 (`journalctl -k | tail` の `cardN`/`connector` 行)。
- DRM が 2つ以上認識されたか:
```bash
ls /dev/dri
cat /sys/class/drm/card*-*/status      # connected / disconnected
```

## 2. 起動 (DRM)

別 TTY (Ctrl+Alt+F3 等) にログインしてから:

```bash
cd ~/Compositor
export XDG_RUNTIME_DIR=/run/user/$(id -u)
NEXUS_CONFIG=examples/multi-output-example.js \
  nix develop .#runtime --command ./target/debug/nexus-compositor 2>&1 | tee /tmp/nexus-2screen.log
```

> `--features drm` は **cargo build** のオプションであって、実行バイナリの
> オプションではありません (`nexus-compositor --features drm` は
> 不明なオプションで終了します)。DRM版は事前に
> `cargo build --locked --features drm` でビルドしたdebugバイナリを使います。

> `examples/multi-output-example.js` は「出力ごとに `DISPLAY n` を出す」サンプル。
> Atlas (既定) はメニュー1画面前提なので、まず出力分離の確認にはこちらを使う。

起動ログに **2つ**の出力が出ること:

```
DRM: output <name> ...
```

### 2b. SSH から起動する (seat なしセッション)

`logind` は seat を持たないセッション (SSH/tmux) の `TakeDevice` を EPERM で
拒否するため、SSH からは既定で DRM デバイスを開けない。Compositor はその場合
**デバイスファイルを直接 open** する方式へフォールバックする
(`NEXUS_DRM_NO_SEAT=1` で明示的に強制もできる)。

- 必要な権限: `/dev/dri/cardN` への ACL/グループ権限 (`video`) と
  `/dev/input/event*` への権限 (`input`)
- DRM master の取得と KMS モード設定は可能 → **2画面構成の確認には使える**
- 制限: **VT切替 (Ctrl+Alt+F1..F12) とセッションの pause/resume 通知は使えない**
  (seat が無いため。本番運用は TTY からの logind 経由起動が正)

```bash
ssh luke@192.168.3.3
cd ~/Compositor
export XDG_RUNTIME_DIR=/run/user/$(id -u)
NEXUS_DRM_NO_SEAT=1 \
NEXUS_DRM_DEVICE=/dev/dri/card1 \
NEXUS_CONFIG=examples/multi-output-example.js \
  nix develop .#runtime --command ./target/debug/nexus-compositor > /tmp/nexus-2screen.log 2>&1 &
```

ログに `seat-less direct device access` が出て、続けて出力が 2つ認識されれば成功。
以降の手順 (3〜8) は TTY 起動でも SSH 起動でも同じ。

> `NEXUS_DRM_NO_SEAT` は値 `1` のときだけ有効 (`0` や未設定では無効)。
> 他の `NEXUS_*` フラグ (`NEXUS_INSPECT` / `NEXUS_NO_FULLSCREEN` /
> `NEXUS_JS_TEST`) も同じです。
> bridge のトークンは **Compositor の起動ごとに再生成**されるので、
> `cat "$XDG_RUNTIME_DIR/nexus-bridge-token"` は必ず起動後に行ってください。

## 3. 出力一覧の確認

```bash
TOKEN=$(cat "$XDG_RUNTIME_DIR/nexus-bridge-token")
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/outputs | python3 -m json.tool
```

期待:

- 要素が **2個**
- それぞれに `name` / `x` / `y` / `w` / `h` / `scale` がある
- `x` が異なる (0 と 1920 など。左右に並んでいれば別値)
- `w`/`h` が各モニターの実解像度
- `sceneId` が **正の整数**で、2件で異なる

live出力には設定JSの評価前から正のunique `sceneId`を割り当てます。設定開始時に
`Nexus.outputs()`を保存するconfigでも2件とも正のIDが返ることを確認します。
出力名ではなく`Output` identityでsceneを区別するため、同名connectorでもIDは
異なります。

> 1個しか出ない場合: connector が `connected` になっているか、
> `NEXUS_OUTPUT` で出力を絞っていないかを確認する。

## 4. 出力別オーバーレイ (画面で見える確認)

- モニター1に `DISPLAY 1 · <name>`、モニター2に `DISPLAY 2 · <name>` が出る。
- **両方同じ内容にならない**こと (共有1枚だと同じ表示になる)。
- 文字が画面外にはみ出さないこと (fractional scaleでもlogical CSS viewportから
  物理サイズへ正しく変換されること)。

## 5. 状態分離 (API 側)

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/debug | python3 -m json.tool
```

期待:

- `overlays[]` に **2件** (出力名ごと)
- 各件が `{"output": "<name>", "hash": <different>, "tex": true, "animating": false, "frames": N}`
- 2件の `hash` が **異なる** (同じなら共有された state が残っている)

`/api/state`も確認します。

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/state | python3 -m json.tool
```

期待:

- `uiScenes[]` に **2件**。`output`/`sceneId`が`/api/outputs`と一致する
- 各件に `focused`/`hovered`/`wantsKeyboard`/`hasDocument`/`animating`と
  `viewport {width,height,scale}`がある
- `viewport`はoverlayのcanonical physical viewportで、scaleは出力の
  fractional scale
- global focusを持つsceneは高々1件。`wantsKeyboard`がtrueなのは
  focusedかつenabledなtext inputがあるsceneだけ
- `focusedTextLen`は入力本文でなくUTF-8 byte長
- `overlayIme`に`active`/`target {sceneId,generation}`、clientの
  `wantActive`/`entered`/`enabled`、serverの`focus`/`activeTextInput`がある

片方だけ差し替えても他が変わらないこと:

```bash
# 例: 出力1の専用オーバーレイだけを差し替える
OUT1=$(curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/outputs \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["name"])')
curl -s -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
  --data "{\"output\":\"$OUT1\",\"html\":\"<div>ONLY DISPLAY 1</div>\"}" \
  http://127.0.0.1:3939/api/overlay-for
```

> 出力1の画面だけが `ONLY DISPLAY 1` に変わり、モニター2は `DISPLAY 2` のまま。
> 解除は `--data "{\"output\":\"$OUT1\",\"html\":\"\"}"` (html を空文字にする)。
> 空HTMLは出力専用overrideを削除する操作であり、直前の専用HTMLを自動復元する
> ものではありません。解除後は全出力共通overlayがあればそれを、なければ内蔵
> 既定overlayへfallbackします。元の専用表示へ戻すには元のHTMLを再設定するか、
> configをreloadしてください。

### 5b. UiScene DOM / global focus / IME lifecycle

出力別DOMとregistry-wide focus/IME recipientの境界を、APIと実際のクリックで
確認します。自動回帰はheadlessで同じcontractを検証しますが、この節の実操作
結果はphysical pointer/IME環境の確認として別記録します。

1. `setText`と`setHtml`を別のcontainerへ適用します。`setText`の値に
   `<input>`等を含んでも **literal text**として表示され、`setHtml`だけがmarkup
   としてinputを生成します。生成/置換した要素へ直後にクリックでき、
   hit-testが古いchildでなく新しいelementを返すことを確認します。構造DOM
   mutationは適用の瞬間にBlitz layout/paint treeを再buildするためです。
2. output 0のinputへfocusし、`/api/state`でoutput 0だけが
   `focused=true`/`wantsKeyboard=true`、他sceneはfalseになることを確認します。
   output 1のinputへfocusを移すと、output 0のeditor値は保持されますが、
   `focused`/`wantsKeyboard`とIME recipientはoutput 1へ移ります。
3. focused inputを`setHtml`で削除するか`disabled`を追加すると、global focusと
   overlay IMEが解除され、compositionが残らないことを確認します。
4. `Nexus.configure({overlay:false})`で全sceneの`focused`/`wantsKeyboard`/
   `animating`がfalse、`overlayIme.active=false`、serverの
   `activeTextInput="none"`になることを確認します。`overlay:true`へ戻しても
   focusは自動復元されません。
5. overlay sourceまたはviewportを置き換えるとdocumentが差し替わり、そのsceneの
   DOM stateは破棄されます。そのsceneがglobal focus所持中ならglobal focus/IMEも
   解除されます。
6. 実IMEの視認確認用inputは、文字・caretと背景を明確に対比させます。検証panelでは
   `color:#111;background:#fff;caret-color:#111`を使います。文字色と背景色が
   同じ設定では、入力有没有を画面から判別できないため「重複/未入力」と誤判定
   しないことを先回帰panelで確認します。

external IMEのauto-repeatは、fcitx5 5.1.23の
`src/frontend/waylandim/waylandimserverv2.cpp`で、physical press時刻を
`repeatTime_`へ保存し、repeat時にそのtimestampでrelease → pressの対を
virtual keyboardへ送る実装です。Nexusはlogical inputの境界をpress/releaseの
対で判定し、releaseでlogical inputを閉じた後のpressを新しいlogical input
(auto-repeat) として扱います。protocol timestamp、具体的な
timestamp contract、既知の制限は [`ime.md`](ime.md)の「Fcitx 5.1.23の
auto-repeat根拠」を参照してください。

実機のIME/auto-repeat視認確認は **release build** で行ってください。debug
buildのCPU scene render (1920x1080で110-144ms) によりphysical keyのreleaseが
fcitx5へ約616ms遅延し、IME内部auto-repeatが11回発火して「1入力が複数文字」
に見えるためです。debug buildのまま実機IMEを確認すると、routingの不具合と
誤診します。

### 5c. 出力別layer (バー/パネル) の実操作確認

出力固定のHTML layer (`Nexus.setLayer` / `Nexus.setLayerFor`) が、実画面で
anchor・z順・入力routingどおりに動くことを確認します。自動回帰はheadlessで
同じcontractを検証しますが、実機での **見た目 (前面/背面) と実pointer** の
確認はユーザー実施とします。

設定例 (config JS):

```js
Nexus.setLayer("bar", {
  html: '<button id="mute" data-nexus="mute">MUTE</button>',
  anchor: "top",   // top / bottom / left / right
  size: 40,
  input: true,
  z: 0,
});
Nexus.setLayerFor("<出力名>", "dock", {
  html: '<span>DOCK</span>',
  anchor: "bottom",
  size: 48,
  input: true,
  z: 5,
});
```

確認項目:

1. 上のlayerが **出力の上端**に、ずれなく描かれること
   (厚みは logical px × 出力scale で物理px)。
2. layerは **オーバーレイより背面**、窓より **前面**
   (z-order: background → window → layer → overlay)。
3. `input:false` のlayerはクリックを奪わず、下の窓/オーバーレイへ届くこと。
4. layer内の `<input data-nexus>` をクリックすると `global focus` がlayer sceneへ
   移り、`/api/state` の `uiScenes[]` で `layer` がそのlayer idのsceneだけが
   `focused=true` / `wantsKeyboard=true` になること。
5. per-output layerは **指定出力だけ**に現れ、専用layerのない出力では
   同じ位置をクリックしてもfocusが奪われないこと。
6. HDMIを抜くとlayer sceneは消えるがpolicyは保持され、同じ出力名へ replug
   すると再表示されること (`/api/state` の `layerSources` で確認)。
7. `Nexus.setLayer("bar", null)` でlayerが即座に消えること。

### 5d. 出力別layerのstate確認

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/state | python3 -m json.tool
```

期待:

- `layerSources.global` にglobal layerのid一覧
- `layerSources.perOutput` に出力名 → 専用layerのid一覧
- `layerSources.outputs[]` に出力ごとの有効layer (`id`/`anchor`/`size`/`input`/`z`)
- `uiScenes[]` にoverlay scene (`layer: null`) とlayer scene (`layer: "<id>"`) が
  混在し、`sceneId` がsceneごとに独立していること

### 5e. 画像・SVGアセットの実操作確認

overlay / layer のHTMLからローカル画像を読み込み、表示・キャッシュ・壊れた
画像での耐性が実機でも同じ契約であることを確認します (自動回帰はheadlessで
同じcontractを検証します)。

設定例 (config JS):

```js
Nexus.setOverlay(
  '<style>html,body{margin:0}</style>' +
  '<img src="pixel_16x16.png" style="width:64px;height:64px">' +
  '<img src="/ui/logo.svg" style="width:120px;height:40px">' +
  '<div style="width:64px;height:64px;background-image:url(/ui/pixel_16x16.png)"></div>' +
  '<img src="broken.png" style="width:32px;height:32px">'
);
```

確認項目:

1. テンプレートの `ui/` に置いたPNG/SVGが **実寸・指定サイズで描画** されること
   (相対URLと `/ui/` 絶対URLの両方)。
2. `background-image` の背景が要素全体に描画されること。
3. 存在しない/壊れた画像 (`broken.png`) の要素だけが **描画されず**、
   周囲の画像とテキストはそのまま表示されること (sceneが落ちない)。
4. `/api/state` の `uiScenes[].images[]` に
   `kind:"raster"` / `kind:"svg"` のentryがあり、壊れた画像は
   `kind:"error"` になること (`<img>` と `background-image` の両方)。
5. `/api/state` の `assetCache` に `entries`/`bytes`/`hits`/`misses` があり、
   `maxFileBytes`/`maxPixels` の上限値が公開されていること。
6. HTMLを差し替えてdocumentを作り直しても画像が再読込され、表示が継続する
   こと (キャッシュはプロセス共有・decodeはscene-local)。
7. `$NEXUS_CONFIG` で設定ファイルを明示している状態でも、テンプレートの
   `ui/` の画像が読まれること (アクティブテンプレートの解決は設定ファイルの
   出所と独立)。

### 5f. アニメーションtimelineの実操作確認

Rust側のtimeline補間 (`Nexus.timeline`) が実機でもoverlay scene・layer scene・
別出力のscene群を横断して動くことを確認します (自動回帰はheadlessで同じ
contractを検証します)。

設定例 (config JS):

```js
Nexus.setOverlayFor(
  "nexus-drm-HDMIA-1",
  '<style>html,body{margin:0}</style><div id="card" style="width:200px;height:80px;background:#3a7"></div>',
);
Nexus.setLayer("bar", {
  html: '<style>html,body{margin:0}</style><div id="icon" style="width:24px;height:24px;background:#7af"></div>',
  anchor: "top",
  size: 40,
  input: true,
  z: 0,
});
```

実行例 (bridge の `/api/eval` 経由):

```bash
curl -s -X POST -H "X-Nexus-Token: $TOKEN" -H 'Content-Type: text/plain' \
  --data '{"code":"(async()=>{globalThis.__tl={done:false};Nexus.on(\"timeline-done\",(e)=>{globalThis.__tl.id=e.id});globalThis.__tl.done=await Nexus.timeline({id:\"intro\",tracks:[{output:\"nexus-drm-HDMIA-1\",selector:\"#card\",prop:\"opacity\",from:0,to:1,duration:600},{output:\"nexus-drm-HDMIA-1\",layer:\"bar\",selector:\"#icon\",prop:\"opacity\",from:0,to:1,duration:600}]});})()"}' \
  http://127.0.0.1:3939/api/eval
```

確認項目:

1. 出力0のoverlayの `#card` とlayerの `#icon` が **同時に** 滑らかに変化
   すること (1つのtimelineでscene群を横断する)。
2. 別の出力 (`nexus-drm-EmbeddedDisplayPort-1`) のoverlayを同じtimelineの
   track対象 (`output` 指定) にすると、その出力側だけが変化すること。
3. 補間中は窓のshadowが **簡略化** されること (動的品質)。
4. 完了時に `timeline-done` イベントが発火し、`Nexus.timeline()` のPromiseが
   解決すること。
5. `Nexus.cancelTimeline(id)` で中断すると、途中停止し最終値は適用されない
   こと。
6. `/api/state` の `animation` に `activeTimelines`/`activeTracks`/`quality`
   (`"reduced"` during animation) / `budgetMs` / `overruns` / `easing` /
   `reduceMotion` が公開されていること。
7. `Nexus.configure({animations:{frameBudget:1}})` と多数のtrackで
   `overruns` が増え、`lastDeferred` が1以上になること (予算超過は次回
   フレームへ回され、Qualityが`reduced`になる)。
8. `NEXUS_REDUCE_MOTION=1` で起動した場合、補間せず **最終値が即時** 反映
   され、完了扱いになること (`animation.reduceMotion` が `true`)。

### 5g. 窓装飾 (window decoration) scene の実操作確認

`__nexus_on_decoration(win)` が返す HTML/CSS frame が、実機でも窓の周囲に
描画されることを確認します (自動回帰はheadlessで同じcontractを検証します)。
server-side の固定装飾 (dim / titlebar / border) は、装飾 scene を持つ窓では
無効化されます (shadow は server-side が残ります)。

> **確認前に overlay を透明にする**: 既定の overlay は全画面を暗くする
> (IME テスト用の `background:rgba(0,0,0,.72)`) ため、そのままだと窓も装飾も
> 28% の輝度で暗く表示され、「看不到」に見える。`/api/overlay-for` で
> `html: "<style>html,body{margin:0;background:transparent}</style>"` を
> 送るか、overlay を使わない設定で起動する。
>
> ```bash
> TOKEN=<NEXUS_BRIDGE_TOKEN>
> curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
>   -d '{"output":"nexus-drm-EmbeddedDisplayPort-1","html":"<style>html,body{margin:0;background:transparent}</style>"}' \
>   http://127.0.0.1:3940/api/overlay-for
> ```

設定例 (config JS):

```js
globalThis.__nexus_on_decoration = (win) => {
  const color = win.active ? "#ff8a3d" : "#3a5a8a";
  return {
    html: `<style>html,body{margin:0;background:transparent}
      .frame{position:absolute;inset:0;border:8px solid ${color};border-radius:12px}
      .close{position:absolute;right:4px;top:4px;width:20px;height:20px}
      </style>
      <div class="frame"></div>
      <button class="close" data-nexus="close"></button>`,
    inset: 8,
    input: true,
  };
};
```

確認項目:

1. 窓の周囲 (inset) にframeが描画されること。frameの内側 (窓の上) は
   透けており、窓の絵が隠れないこと。ring は窓の縁に接していること
   (CSS `inset` を `inset - border幅` にする。例 `inset:32` + `border:8px`
   なら `.frame{inset:24px}`)。
2. フォーカスしている窓としていない窓で、frameの色 (focus連動) が変わること。
   `__nexus_on_decoration` には `active` と `hovered` が渡っている。
3. ポインタを窓へ入れると `hovered:true` で再解決され、色が変わること。
4. 装飾を持つ窓では、server-side の dim / titlebar / border が **出ない** こと
   (shadow は出ること)。
5. `input:false` の場合、装飾のボタンにアクセスしても窓のclientが反応する
   こと (装飾は client へ素通し)。`input:true` の場合、inset の枠部分的ボタン
   だけが装飾側で反応し、**窓本体 (client所有領域) のクリックは client へ
   届く** こと。
6. `/api/state` の `uiScenes[]` に `decoration: <window id>` のentryがあり、
   `viewport` が「窓 + inset*2」になっていること。`decorations[]` に
   `window`/`inset`/`input`/`htmlLength` が公開されていること。
7. `Nexus.dom.request({op:"setText", selector:..., text:..., decoration:<id>})`
   で装飾 scene のDOMだけを書き換えられること (overlay scene には影響しない)。
8. `Nexus.timeline({tracks:[{decoration:<id>, selector:..., prop:"opacity", ...}]})`
   で窓装飾 scene へ補間が適用され、完了通知 (`timeline-done` / Promise解決) が
   届くこと。
9. 窓を閉じると装飾 frameが消え、`/api/state` の `uiScenes[].decoration` と
   `decorations[]` のentryも消えること (再オープンで新しいsceneとして生成)。
10. frame が **点滅しない** こと。Terminal などで描画が継続する client を
    置いた状態で連続キャプチャすると、差分は client の文字領域だけで、装飾
    の ring 領域には差分が出ないこと。client だけが部分更新 (partial
    damage) するフレームでも、窓の内容が背景色へ飛かないこと。
    - 補足: 描画要素へ渡すdamageは **dest原点基準** でなければならない
      (出力絶対のままだと GLES が矩形を幅0へ潰す = 点滅)。
      `docs/roadmap.md` の R-7 を参照。
    - `grim` 等の screencopy は frame damage を全画面へ強制するため、
      スクリーンショットだけ对比しても点滅の差分は出ない。実机的には
      連続 Partial damage フレーム (busy client) 中の目視で判定する。
11. 装飾のHTMLを差し替えても (例: `__nexus_on_decoration` の戻り値を書き換え
    → `Nexus.relayout()` で再解決) 新しい frame が反映されること。差し替えが
    検知されないと古い frame のままになる。
12. ログが膨らまないこと。`/tmp/nexus-device-compositor.log` が数時間で
    100MB を超えていないこと (`overlay source policy: retaining per-output
    sources ...` は出力集合が変わった時だけ出る)。

### 5h. テーマ (CSS custom property) の実操作確認

テーマ (E-3) は Rust 側の `ThemeState` が正本で、各出力のscene document 先頭に
`<style>html{--nexus-*}</style>` として注入されます。出力別 patch は
**global への相対差分** なので、global を変えても出力別の上書きは追従します。

設定例 (config JS):

```js
// scene 側でテーマ変数を参照する (layer / overlay / 窓装飾すべてで有効)
Nexus.setLayer("bar", {
  html: `<style>
    html,body{margin:0}
    .bar{position:absolute;inset:0;display:flex;align-items:center;
         padding:0 12px;gap:8px;
         background:var(--nexus-panel);color:var(--nexus-text);
         border-bottom:1px solid var(--nexus-border);
         font-family:var(--nexus-font);}
    .dot{width:10px;height:10px;border-radius:var(--nexus-radius);
         background:var(--nexus-accent);}
  </style><div class="bar"><span class="dot"></span><span>Nexus</span></div>`,
  anchor: "top",
  size: 32,
  input: true,
});

// 共有テーマ (全出力)
Nexus.setTheme({ dark: false, accent: "#ff8a3d", panel: "#20242c" });

// 出力別テーマ (global への相対差分)
Nexus.setThemeFor("nexus-drm-EmbeddedDisplayPort-1", { accent: "#00ff88" });
```

確認項目:

1. テーマ変更が **即時** に反映されること (scene が再描画される)。
2. `Nexus.setThemeFor` の対象出力だけが色が変わること (他出力は global に追従)。
3. global を変えると、per-output patch を **上書きしている項目だけ** が
   per-output 値のまま残り、他項目は global へ追従すること。
4. `Nexus.setThemeFor(output, {})` で出力別 patch が解除され、global へ戻ること。
5. `GET /api/theme` が `{global:{...},perOutput:{...}}` を返すこと。
   `GET /api/state` の `theme.effective.<出力名>` が
   「global + その出力のpatch」を合成した有効テーマであること。
6. 不正な色 (例 `red;} body{display:none}`) を渡しても **テーマが壊れない** こと
   (patch 全体が拒否され、ログに `theme rejected` が出る)。
7. `Nexus.theme.on("changed", cb)` / `Nexus.on("theme-changed", cb)` で
   変更通知が届くこと (`{type:"theme-changed", scope, theme}`)。
8. テーマ変更で scene-local のDOM state (inputの値など) が消えるのは
   **既知の副作用** (document再構築のため)。必要なら変更後に再入力する。

観測コマンド:

```bash
TOKEN=<NEXUS_BRIDGE_TOKEN>
# 現在のテーマ
curl -sf -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3940/api/theme
# 共有テーマを差し替える
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"accent":"#ff8a3d","dark":false}' http://127.0.0.1:3940/api/theme
# 出力別テーマを差し替える
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"output":"nexus-drm-EmbeddedDisplayPort-1","theme":{"accent":"#00ff88"}}' \
  http://127.0.0.1:3940/api/theme-for
# 出力ごとの有効テーマ
curl -sf -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3940/api/state \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["theme"]["effective"])'
```

#### 客観計測 (自動)

1〜4 と 6 は `scripts/device-verify/theme-check.sh` で **客観的に** 判定できる
(BAR 左端の `#theme-chip` が `var(--nexus-accent)` を使うため、ピクセル色で
観測できる)。実機 (2画面 DRM) での結果は **2026-12-02 に7判定すべて PASS**。

```bash
cd ~/Compositor
bash scripts/device-verify/theme-check.sh
```

| # | 判定 | 実機での観測 (2026-12-02) |
|---|---|---|
| 1 | global 変更 → 両出力 | `#ff8a3d` で両出力 `255,138,61` |
| 2 | per-output → 対象出力だけ | eDP `#00ff88` → eDP `0,255,136` / HDMI `255,138,61` |
| 3 | global を変えても per-output は保持 | global `#0000ff` → eDP `0,255,136` / HDMI `0,0,255` |
| 4 | 不正値は拒否 | `theme rejected` ログ＋両出力とも不変 |
| 5 | 空 patch で解除 | eDP が `0,0,255` へ復帰 |
| 6 | 既定色へ戻せる | eDP `91,108,255` |

残るのは **目視** 項目 (7のイベント通知が実際に届くこと、シーン側の見た目が
壊れないこと、テーマ変更で focus/IME が外れることの体感) だけ。

### 5i. 通知 / OSD の実操作確認

通知 (E-5) は Rust 側の `NotificationState` が正本です。`Nexus.notify(spec)` /
`POST /api/notify` で追加し、`Nexus.dismissNotification(id)` /
`POST /api/notify/dismiss` で消します。通知1件は出力ごとに1つの scene になり、
出力の **右下** に段積みして **overlay より前面** に描画されます。
`output` を省略した通知は **追加した時点** のアクティブ出力へ固定されます
(ポインタを別画面へ動かしても通知は移動しません)。

```bash
TOKEN=<NEXUS_BRIDGE_TOKEN>
BASE=http://127.0.0.1:3940

# 通知を1件出す (出力省略時はアクティブ出力)
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"title":"Nexus","body":"通知テスト"}' "$BASE/api/notify"

# 現在の通知一覧 (件数と要約)
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/notifications"

# 通知 scene の状態 (通知は overlay scene と別物として並ぶ)
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["notifications"]["count"]); print([s.get("notification") for s in d["uiScenes"]])'

# 消す (消した通知の scene も破棄される)
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"id":"n1"}' "$BASE/api/notify/dismiss"
```

実機で確認する項目:

1. 通知が **出力の右下** に現れ、**BAR やオーバーレイより手前** に描画される。
2. `output` を指定すると **その出力だけ** に出る (省略時はアクティブ出力)。
3. 出力あたり **3件** まで表示され、それ以上は **queue** で待つ
   (4件目を出しても画面には3件しか出ない)。
4. 前面の通知を消すと、queue に積まれていた通知が **昇格** して表示される。
5. `ttlMs` を付けた通知は時間後に **自動で消える** (scene も破棄される)。
6. 通知は **クリックできない** (背景の窓 click を奪わない)。
7. テーマ (E-3) を切り替えると通知の見た目 (アクセント色・パネル色) も追従する。

objective 計測 (物理ポインタ・目視不要) は
`scripts/device-verify/notification-check.sh` が 1〜5 と 7 を自動判定する
(2026-12-02 の実機で8判定すべて PASS)。残るのは 6 (入力を奪わないこと) の
体感だけ。

#### 通知ゾーン表示 (通知が出る場所)

通知 toast と同じ場所 (出力の右下 360x64, margin 16) には、通知が無くても
**控えめな角丸枠 (1px, 低アルファ, テーマの accent 色)** が常設します。
「通知はいつどこに出るのか」を目で追えるようにするための表示で、
通知が出ているときは toast が枠の上に重なります。

```bash
TOKEN=<NEXUS_BRIDGE_TOKEN>
BASE=http://127.0.0.1:3940

# 通知ゾーンの矩形 (出力ごと) と表示の有無
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/notification-zone"
# {"outputs":[{"output":"...","x":1544,"y":1000,"w":360,"h":64}], "width":360, "height":64, "margin":16, "hint":true}

# 枠を非表示にする (既定は表示)
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"notifications":{"zoneHint":false}}' "$BASE/api/configure"
```

> `POST /api/configure` は `Nexus.configure(obj)` と同じ形を受け取る。
> 検証で受け付けられるキーは `cursor` / `overlay` / `animations` / `effects` /
> `layout` / `grid` / `window` / `keyboard` / `input` / `notifications` /
> `theme` で、未知のキーは `400` になる。

実機で確認する項目:

1. 通知が無い出力でも **右下に控えめな枠** が見え、通知がその枠の位置に
   出る (枠と toast が重なる)。
2. `Nexus.configure({notifications:{zoneHint:false}})` で枠が消え、
   `true` で戻る。
3. テーマの accent 色を替えると枠の色も追従する。

objective 計測 (目視不要) は `scripts/device-verify/notification-zone-check.sh`
が 1〜3 を自動判定する (枠の ON/OFF フレーム差分から、1pxの輪郭であることと
アクセント色への追従を実ピクセルで検証する)。
2026-12-03 の実機 (2画面 DRM) で全判定 PASS: 差分 868px (= 輪郭の長さ
2*(360+64)=848 程度。塗りつぶしなら矩形面積 23040px になる)、差分 bbox は
`(1544,1000) 360x64` で公開矩形と完全一致、復元色 `#5766f3`。

### 5j. カスタムタイル (E-1c) の実操作確認

`Nexus.setTile(id, spec)` / `Nexus.setTileFor(output, id, spec)` で
**出力内の任意矩形** に HTML scene を置きます。矩形は出力local **logical px**
(layerの厚み、装飾のinsetと同じ単位)、物理px変換は出力scaleです。
タイルは **窓より背面** (`background → tile → decoration → window → layer →
overlay`) に描画されるため、矩形の中に窓があると窓に隠れない余白部分だけが
visibleになり、空タイルなら矩形全体がそのまま見えます。

```bash
TOKEN=<NEXUS_BRIDGE_TOKEN>
BASE=http://127.0.0.1:3940

# 全出力共通のタイル (100x60 logical px)
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"id":"tile:test","spec":{"html":"<style>html,body{margin:0;background:transparent}.b{position:absolute;left:10px;top:8px;padding:4px 10px;border-radius:999px;background:#204080;color:#fff;font:12px sans-serif}</style><div class=b>TILE</div>","rect":{"x":40,"y":50,"w":100,"h":60},"input":false,"z":0}}' \
  "$BASE/api/tile"

# 出力1専用のタイル (専用定義はglobalを上書き)
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"output":"nexus-drm-EmbeddedDisplayPort-1","id":"tile:dock","spec":{"html":"<div>DOCK</div>","rect":{"x":1200,"y":700,"w":360,"h":200}}}' \
  "$BASE/api/tile-for"

# 定義一覧 / scene の状態
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/tiles"
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["tileSources"]); print([(s.get("output"),s.get("tile"),s.get("viewport")) for s in d["uiScenes"] if s.get("tile")])'

# 削除 (global を消すと出力専用定義へ戻る / 専用定義を消すとglobalへ戻る)
curl -sf -X POST -H 'Content-Type: application/json' -H "X-Nexus-Token: $TOKEN" \
  -d '{"id":"tile:test","spec":null}' "$BASE/api/tile"
```

実機で確認する項目:

1. タイルの HTML が **指定矩形の位置と大きさ** に描画される
   (出力scale 1.0 なら logical px = 物理px)。
2. `Nexus.setTileFor` のタイルは **その出力だけ** に現れる
   (global タイルは全出力に出る)。
3. タイルは **窓より背面**。窓がその矩形を覆うとタイルは隠れる
   (窓に隠れない余白部分だけがvisible)。
4. 既定 `input:false` のタイルは **クリックを奪わない** (窓のクリックが通る)。
5. 出力の unplug/replug で **source policy は保持**され、同じ出力名へ戻ると
   タイルが再適用される。
6. Atlas テンプレート (既定) の WS モードで、タイル左上に **番号バッジ** が出る
   (`NEXUS_TILES_ONLY=1` の空タイルモードで clearest)。

objective 計測 (物理ポインタ・目視不要) は
`scripts/device-verify/tile-check.sh` が 1〜7 を自動判定する
(2026-12-02 の実機で7判定すべて PASS: global タイルは両出力で指定矩形の
bbox と一致 / per-output は eDP のみで HDMI には 0px / 窓の周囲の帯には
タイル色があり窓の本体には 0px / DOM 変更はタイル矩形内だけ / 合成クリック
後も tile scene は focused でない / 削除で scene も消える / 不透明 overlay
下ではタイル色が出ない)。残るのは 4・5・8 の体感 (physical pointer と
HDMI 抜挿) だけ。

### 5k. カーソルの画面外防止

ポインタは **出力layoutのunion** (全出力矩形の和集合) の内側に収めます。

- いずれかの出力矩形の内側ならそのまま (隣接する出力の **境界は横断できる**)。
- 外側なら最も近い出力の縁で止まる (**上下と外周はブロック**)。
- 出力が1つも無い (未接続) 時は位置を変えない。
- protocol拘束 (`zwp_pointer_constraints_v1` の locked/confined) が有効なときは
  protocol側の拘束を優先して丸めない。

```bash
TOKEN=<NEXUS_BRIDGE_TOKEN>
BASE=http://127.0.0.1:3940

# 現在のポインタ位置 (global logical px)
curl -sf -H "X-Nexus-Token: $TOKEN" "$BASE/api/state" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["pointer"])'
```

実機で確認する項目:

1. 上下の端までカーソルを動かしても **画面外へ出ない** (縁で止まる)。
2. 左右の外周 (eDPの左端 / HDMIの右端) でも **画面外へ出ない**。
3. eDP と HDMI の **境界 (eDP右端 = HDMI左端) は横断できる**
   (境界で引っかからない)。
4. マウスを rapidly に振ってもカーソルが消えない (描画位置が壊れない)。

objective 計測 (物理ポインタ・目視不要) は
`scripts/device-verify/cursor-check.sh` が 1〜3 を自動判定する
(合成入力でポインタを画面外へ動かし、`GET /api/state` の `pointer` で
丸められた位置を観測する。4 は体感)。
2026-12-03 の実機 (2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080)
で全判定 PASS: 上下は y=0 / y=1079 で停止、外周は x=0 / x=3839 で停止、
eDP と HDMI の境界 (x=1920) は横断できた。

### 実機IMEの起動条件 (許可リスト / 起動順)

日本語入力が効かない場合は、まず **外部IMEが compositor に接続できているか**
を確認します。IME daemonが停止しているとキーだけがそのままclientへ届き、
日本語入力は一度も発火しません。

```bash
# 1) IME daemon が起動しているか
pgrep -af fcitx5

# 2) compositor 側で IME global が許可されたか (denied が無いこと)
grep "ime global denied" /tmp/nexus-device-compositor.log
#   fcitx5 の pid が denied に含まれていたら接続できていない
grep "ime global denied for client pid=$(pgrep -f 'fcitx5' | head -1)" \
  /tmp/nexus-device-compositor.log
```

- `NEXUS_IME_CLIENTS` は **実際に Wayland へ接続する process の
  `/proc/<pid>/exe`** と一致させる必要があります。Nix の `fcitx5-with-addons` の
  `bin/fcitx5` は C ラッパーで、実行時に別packageの実体binaryを `exec` します。
  ラッパー側を指定すると device/inode が一致せず `ime global denied` になり、
  **日本語入力が一切できなくなります**。実体binaryのpathを指定してください
  (手順は [`ime.md`](ime.md#nixos-の-c-ラッパー-makecwrapper-に注意) 参照)。
- `NEXUS_SESSION_LOCK_CLIENTS` を省略すると session-lock global が
  fail-closed で全面無効化されます。IME とは別の許可リストなので省略しません。
- compositor が global を広告し終えてから IME を接続させます。同時起動すると
  identity 判定が `exec` 途中の process を参照して誤 deny されます。
- 実機用の起動スクリプト (compositor → bridge 待ち → IME → denied 確認 →
  必要なら IME だけ再起動) は実機の `~/run-nexus-release-e1b.sh` に置いています。

### 実機IMEの自動検証 (`scripts/ime-verify.sh`)

release buildのcompositorとfcitx5が起動済みの実機で、合成キー入力を使って
次の3項目を自動判定します。
1. English: 1入力 = 1文字
2. English: 長押し (1.2秒保持) = 複数文字 (auto-repeatが効く)
3. Japanese: 1入力 = 1文字 (debug buildの入力遅延で「13文字」になる現象の回帰)

```bash
# 実機 (release buildのcompositorとfcitx5が起動済みの状態で)
cd ~/Compositor
NEXUS_TOKEN=nexus-ime-test-87efd17 \
NEXUS_BASE=http://127.0.0.1:3940 \
NEXUS_CONFIG=/tmp/nexus-ime-two-screen-test.js \
  ./scripts/ime-verify.sh
```

- 合成キーは `/api/input` の `forward:true` を通すので、実キーボードと同じ
  「physical key → IME grab → virtual keyboard → scene」の経路を検証します。
- `NEXUS_CONFIG` のpanelに `<input id="ime-left" data-nexus="ime-left">` が
  必要です。スクリプトは実行中だけ設定ファイルへ global focus 用の
  `Nexus.setInterval` ブロックを追加し、終了時に元へ戻します。
- key payloadはスクリプト内で固定値です。実行のたびに `python3` を起動すると
  press→releaseが数十ms伸び、fcitx5のauto-repeat (delay 200ms) が誤発火して
  「tapでも2文字」になります。
- 判定は `/api/state` の `focusedTextLen` (UTF-8のbyte数) を使います。
  「あ」= 3 bytes なので、Japanese 1入力は `+3`、13文字なら `+39` です。
- 2026-11-28のrelease build実機確認: **3 passed / 0 failed**
  (English tap +1文字、長押し1.2秒で27文字、Japanese tap +3 bytes)。
  application listenerのkey press/releaseは **0 / 0** で、releaseの漏出なし。
- 2026-11-29に再確認: `NEXUS_IME_CLIENTS` が C ラッパー (not the real binary)
  を指していたため `ime global denied` になり、日本語入力が dead だった。
  実体binaryのpath + 起動順修正 + IME再起動で **3 passed / 0 failed** を確認。

IME transactionは`(sceneId, generation)`をtargetとしてfenceします。同一scene内で
inputを切り替えた後の古いcommitはdeliveryされません。payload receipt targetと
現在targetの一致は必須で、`done.serial`が既知epochならそのepoch targetも
照合します。serial 0/unknown serialはprotocol仕様どおりpayloadをdropしません。
詳細なordered server-focus遷移順序は [`ime.md`](ime.md)を参照してください。

## 6. 毎フレーム再描画バグがないこと

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/stats/frame | python3 -m json.tool
sleep 5
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/stats/frame | python3 -m json.tool
```

期待 (`multi-output-example.js` の静止HTMLなら):

- `overlay_renders` が 5秒で **増えない** (増殖しているなら毎フレーム再描画バグ)
- `overlay_animating` が `false`
- compositorのevent loopは継続している。静止sceneでは`frames_total`が増えず、
  `frames_skipped`の増加やloop回数の増加が正常な場合があるため、描画進行の
  判定は`overlay_renders`安定と併せて確認する

> Atlas (既定) だとメニューに時計があるため **1秒に1回** `overlay_renders` が増える
> のが正常。相手が数倍に増えていたら異常。

## 7. CPU / ログ

```bash
top -b -n1 | head -15
journalctl -u nexus -n 50 --no-pager   # systemd (unit) を使う場合
tail -n 50 /tmp/nexus-2screen.log
```

- `nexus-compositor` の CPU が Constant な高値 (30%以上) なら idle Sleep が効いていない疑い。
- ログに `overlay render failed` / `overlay texture import failed` が繰り返し出る場合は要調査。

## 8. fractional scale (multi-output実測)

別|scale| で起動し直し、**オーバーレイと方眼が scale 倍で拡大されていない**か確認:

```bash
NEXUS_SCALE=1.5 NEXUS_DPMS_TIMEOUT=0 NEXUS_CONFIG=examples/multi-output-example.js \
  nix develop .#runtime --command ./target/debug/nexus-compositor
```

- `DISPLAY n` の文字が **1.5倍** (物理px換算) で、**画面中央**に見えるのが正しい。
  - 大きさが 1.5倍なのに **右下寄り** なら「シーン要素が scale 倍された」旧バグ。
  - 文字が **小さい** (1/1.5倍) なら「screencopy が実バッファの2倍サイズを要求した」旧バグ。
- 方眼 (`Nexus.configure({grid:{show:true}})` 相当) の **間隔が論理px基準**で保たれること。
- layer-shell bar/wallpaperの端は、Smithay 0.7.0の`LayerMap`の
  scale→round→transform順と`Space`のtransform→scale→ceil順との差で最大1px
  ずれる既知制限があります。`LayerMap`のprivate geometryをapplication側からは
  補正できないため、F5は未修正の既知制限です。同梱したlocal patchはXDG role
  validationとordered text-input focus transitionを対象としており、この丸め順は
  変更しません。1pxを超えるずれは不具合として記録します。
- `NEXUS_DPMS_TIMEOUT=0` を付けると無入力での画面消灯を防げる (確認中は推奨)。

### 8a. output transform contract

- Waylandの`wl_output.transform`は実際のmonitor transformとして広告し、
  pointer→DOM routing、logical size、overlay hit-test、IME cursor位置で同じ
  transformを使います。
- 90/270度回転出力では、transform後のlogical `w/h`とsource modeの
  `w/h`が入れ替わり、IME cursor矩形も幅高が交換されます。overlay sceneの
  canonical viewportはtransform前のmode物理サイズです。
- WinitのOpenGL Y反転補正はrenderer-onlyで、
  `output.current_transform() + Transform::Flipped180`として合成時にだけ
  適用します。補正値を出力広告やpointer/DOM routingへ混ぜないことを
  unit/E2Eで確認します。
- 実機monitorの物理transform変更は D-3で opt-in 実装済みです。DRM実画面で
  90/270度を設定できる環境で確認できるまで **未検証** として記録します。
  (物理 **mode** 切替は D-1で opt-in 実装済み。mode変更自己也 viewportの
  更新を伴うため、実画面での確認は `scripts/device-verify/mode-check.sh`
  と併せて行います。)
- 実機での確認 (2026-12-06): `scripts/device-verify/transform-check.sh` の
  判定10項目が eDP / HDMI × 90 / 180 / 270度 の全6組み合わせで PASSし、
  `transform-manual.sh` による目視確認も両出力で完了しました
  (判定 A)。詳細は §9.4「monitor transform の実機確認 (D-3)」を参照。

### 8b. キャプチャ (screencopy) の確認

`grim -o <出力名>` は**物理pxそのまま**のサイズ (1920x1080) の PNG になること。
2倍サイズ (3840x2160) になり絵が欠けたら screencopy のサイズ告知バグ。

```bash
export WAYLAND_DISPLAY=wayland-nexus-0
grim -o nexus-drm-EmbeddedDisplayPort-1 /tmp/shotA.png
grim -o nexus-drm-HDMIA-1         /tmp/shotB.png
# PNG の IHDR から寸法を読む
od -An -tu4 -j16 -N8 --endian=big /tmp/shotA.png    # → 1920 1080
```

- 2枚が **別々の内容** (DISPLAY 1 / DISPLAY 2) であること。
- 文字が画面中央にあること (隅や右下に寄っていないこと)。

## 9. P0 protocol / 2画面実機確認

### 9.0 output lifecycle / input ordering

DRM/headless backendはhotplug・resizeを後続input dispatchより先に反映し、
その後でscene registryとdocumentを同期します。確認項目は次の通りです。

- unplug時、removed outputのscene/DOM/textureを破棄してから同一周のinputを
  routeしません。そのsceneがglobal focus所持中ならglobal focusも解除します。
  解除済みのoutputへ古いpointer eventを送ってもfocusやIMEが移動しないことを
  確認します。
- replug時、接続identityが新しいため同じ出力名でも **新しい正の`sceneId`**
  を割り当てます。古いIDやdocumentを復元しません。
- resize時、output identityは変わらないため`sceneId`を維持します。ただし
  canonical viewportとdocumentを新しいmodeサイズへ更新してから後続inputを
  処理します。更新前のviewportでは届かなかった位置のclickが、新viewportの
  inputへ届くことを確認します。
- viewport/sourceのdocument差し替えでscene-local DOM stateは破棄されます。
  そのsceneがglobal focus所持中ならglobal focus/IMEも解除されます。focused inputの
  値はdocumentごと破棄されます。
- unplugで破棄するのはscene/DOM/textureだけです。**出力別のoverlay source
  policy (`Nexus.setOverlayFor`) は保持**され、同じ出力名へ replug すると
  専用overlayが再適用されます。policyの破棄は出力集合変化の共有path
  (`prepare_ui_scenes`) が一括で扱い、DRM backendとheadless backendで同じ
  経路を通ります。確認項目は、HDMIへ設定した専用overlayを抜いても
  内蔵既定overlay (赤い `config error` バナー) に落ちず、replug後に専用
  overlayが戻ることと、`GET /api/state` の `overlaySources.perOutput` に
  entryが残っていることです。

headlessのhotplug/resize controlはorderingの自動回帰専用hookです。実機の
physical hotplug操作を完了した証拠にはせず、physical connectorの挿抜は
引き続き未検証です (DRM hardware mode切替は opt-inで実装済み。実機客観計測は
`scripts/device-verify/mode-check.sh`、physical output disable は
`scripts/device-verify/disable-check.sh`、monitor transform 変更は
`scripts/device-verify/transform-check.sh` で確認済み)。

### 9.1 multi-outputのglobal座標

- 通常窓を左右 monitor境界までドラッグし、窓の左上global座標と clientが受け取る
  `wl_surface`配置が一致すること。
- `swaybg -o <出力名>` を各出力へ1枚ずつ起動し(layer-shell)、左右それぞれへ
  置かれること。Top/Overlay barも出力境界をまたいで描かないこと。
- cursorを左右境界来回移動し、表示位置が1 monitor分だけ飛ばないこと。
- cursorは **画面外へ出ない** (上下と外周はブロック)。左右 monitor の
  境界 (eDP右端 = HDMI左端) は **横断できる**。
- IME候補窓 (fcitx5) を出力境界上で開いたとき、候補窓がcursorのglobal座標へ
  追従し、別monitorの左上や表示座標0へ戻らないこと。xdg toplevel popup、
  layer-shell popup、subsurfaceをparentにした候補窓でも同じparent-origin解決が
  使われること。
- `Nexus.setMarks` / `/api/marks` の矩形は **global座標** であること。境界をまたぐ
  矩形をAPIで設定し、どの出力の HitTest/描画へ反映されるか確認する。
- F1: DRM absolute pointer/touch deviceが `Device::output_name()` で指定された
  kernel connector出力へ対応すること。`eDP-1`のdeviceはeDP-1側、`HDMI-A-1`の
  deviceはHDMI側だけへ座標を写像し、出力境界で飛ばないことを確認する。
  connector対応がないdeviceはfallbackした先頭出力の全域を使う。
  tablet-tool pen eventsは本項の対象外です。
- F3: 異なるabsolute deviceを交互に動かしても、一方の移動履歴を他方へ持ち込まない。
  各deviceの最初のsampleで不自然な移動 eventが加算されないことを確認する。

### 9.2 session-lock (全出力surface + present境界)

session-lock権限は実行fileのcanonical path + device/inode + size/mode/owner/ctimeを
照合し、root/current user所有・group/other非書込を要求します。Compositor起動前に、
build済みclientの **絶対path** を指定してください。pathname/device/inode方式は
`LD_PRELOAD` や起動前のsame-user改変までは区別できないため、実機では接続許可と
fallback状態を含めて確認してください。

```bash
cd ~/Compositor
export NEXUS_SESSION_LOCK_CLIENTS="$PWD/target/debug/examples/fake-session-lock"
NEXUS_DPMS_TIMEOUT=0 NEXUS_CONFIG=examples/multi-output-example.js \
  nix develop .#runtime --command ./target/debug/nexus-compositor \
  > /tmp/nexus-2screen.log 2>&1 &
```

別端末/SSHで:

```bash
cd ~/Compositor
export WAYLAND_DISPLAY=wayland-nexus-0
FAKE_SESSION_LOCK_STATE=/tmp/fake-session-lock.state \
  ./target/debug/examples/fake-session-lock
```

期待:

- clientが全 `wl_output` へlock surfaceを作り、各surfaceのconfigureを受け取る。
- lock要求直後は **pending** となり、通常窓・通常描画が消え、keyboard/pointer/
  button/axis/touchが通常のclientへ漏れないこと。pending中はlock surfaceの
  内容ではなくopaque blackだけが各出力へ表示されること。
- `locked` eventは **両出力のlock-only black frameがpresent済み** の後にだけ
  到着すること。片方だけ古い内容のまま `locked` にならないこと。
- Winitはswap submitしか得られずscan-out通知がないため、`locked`を送らずdeadlineで
  `finished`になること。headlessのprotocol simulatorは明示opt-inに限り、
  physical presentの証拠にはしないこと。
- `locked` eventの **次frameから** lock surface contentが表示されること。
- lock中の `grim`/screencopy requestはunlockまで保留せず、現在のlock frameを
  **即時** 返すこと。pending中も通常描画を隠したopaque black frameを返す。
  DRMはlock-only scene、Winitはlock frameをoffscreenへ描画したtextureを
  screencopy元として使うこと。
- 全出力のopaque black frameが2秒以内にpresentできないrequestは `finished`
  で終了すること。lock surface未作成の出力、underlying `wl_surface` の破棄、
  `ext_session_lock_surface_v1` resource単独の破棄はopaque black fallbackとなること。
  lock-surface resourceだけを破棄してunderlying surfaceを別outputで再利用すると
  `role` protocol errorになること。
- lock rootのsubsurfaceを破棄した場合はroot残る間だけcontent世代を更新し、
  古いcontentのframe callbackを進めないこと。root自体の破棄はopaque black
  fallbackへ戻ること。
- `wp_viewport`のsource-only lock surfaceでは、source rectangleの寸法が
  configure/ackの寸法判定に使われること。
- active lockが存在する状態で別のlock objectが `finished` を受けた場合、その
  denied objectのsurface作成・破棄・切断がactive lockへ影響しないこと。
- pending中にlock objectを破棄するとrequestは破棄され、通常描画・通常入力へ戻って
  同一接続で再試行できること。pending中のclient切断もrequestを破棄するが、切断済み
  接続は再接続が必要。locked event到着後にclientが終了した場合は
  protocol仕様どおりunlockせず、opaque black fallbackのまま
  `session_locked: true` が維持されること。
- lock中の `/api/stats/frame` は `session_locked: true`、
  `session_lock_confirmed: true` であり、fallback出力がある場合だけ
  `session_lock_fallback_outputs` が1以上になること。
- unlock後は `session_locked: false` と `session_lock_confirmed: false` へ戻り、
  lock前のfocus/clipboard focusが戻ること。

#### 9.2.1 session-lock secure recovery (takeover, D-4)

`ext-session-lock-v1` に `authenticate` request は無い (wayland-protocols 0.32) なので、
認証は **client 責務**、成功の合図は `unlock_and_destroy` のみです。Compositor は
**takeover (引き継ぎ)** を compositor policy として許可しています。引き継ぎには
**別 allowlist** `NEXUS_SESSION_LOCK_RECOVERY_CLIENTS` が必要です
(`NEXUS_SESSION_LOCK_CLIENTS` とは別。空/未設定なら誰も引き継げない fail-closed)。

##### 【推奨】1コマンドで完了する目視確認

```bash
cd ~/Compositor
nix develop --command bash scripts/device-verify/session-lock-recovery-manual.sh
```

このスクリプトが **手順の全部** を自動進行します。ユーザーがやることは
**「実キーボードで token を打って Enter」だけ** です。

| ステップ | 脚本が行うこと | 画面で見るべきこと |
|---|---|---|
| [1] | `fake-session-lock` (primary owner) で lock させる。この client は lock 確定後にプロセス終了するので **owner 死亡** になる。Compositor は locked のまま維持し引き継ぎを募集する | 画面は **真っ黒** が正常 (primary の lock surface は不透明黒。owner 死亡後の fallback も黒) |
| [2] | `fake-session-lock-recovery` を **対話モード** で起動し、Compositor に owner を引き継がせる | **両出力** に recovery UI が出る (暗い背景＋中央パネル＋見出し `NEXUS SESSION LOCKED`＋入力欄＋`Enter: unlock / Esc: cancel`)。片出力だけなら **bug** |
| [3] | token 入力と Enter を待つ | 打った文字が入力欄に **● (masked dot)** で1文字ずつ増える (増えないなら keyboard が届いていない)。Enter 後 **通常画面 (BAR/DOCK/窓) へ戻る** (戻らないなら bug) |

**注意 (token に大文字が含まれる場合)**: `wl_keyboard.key` は **evdev keycode**
(xkb keycode ではない。protocol は「xkb keycode を得るには key event の keycode に
8 を足す」と明記) なので、recovery client は **+8** して keymap へ解決します。
また **修飾キー (Shift 等) は press で保持し release で離す** 必要があります
(press ごとに押して離すと Shift+letter が小文字のままになり、token が一致しません)。
大文字を含む token を使う場合は、入力欄の ● の数と(token の文字数が)合っている
ことを確認してください。

**実施記録 (2026-12-12, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=192,0
1920x1080)**: 上記スクリプトをユーザー実施し、**A/B/C の3点すべて PASS**
(両出力に recovery UI が出る / 入力欄に ● が増える / Enter で通常画面へ戻る)。

スクリプトは最後に session を unlocked へ戻します (恒久的な状態変更を残さない)。
locked のまま残す場合は `NEXUS_SESSION_LOCK_MANUAL_KEEP_LOCKED=1` を付けます。
入力待ちの既定は 120 秒 (`NEXUS_RECOVERY_TIMEOUT_SECONDS=300` で変更可)。

##### 前提の準備

Compositor の起動 (allowlist は **絶対path** で指定):

```bash
cd ~/Compositor
export NEXUS_SESSION_LOCK_CLIENTS="$PWD/target/release/examples/fake-session-lock,$PWD/target/release/examples/fake-session-lock-recovery"
export NEXUS_SESSION_LOCK_RECOVERY_CLIENTS="$PWD/target/release/examples/fake-session-lock-recovery"
bash scripts/run-nexus-release.sh scripts/device-verify/config.js
```

recovery client 側の token を用意します (既定は
`~/.config/nexus/recovery.token`、または `NEXUS_RECOVERY_TOKEN` /
`NEXUS_RECOVERY_TOKEN_FILE`):

```bash
install -d -m 700 ~/.config/nexus
printf '%s\n' 'my-recovery-token' > ~/.config/nexus/recovery.token
chmod 600 ~/.config/nexus/recovery.token
```

client binary の build (実機):

```bash
cargo build --release --features drm --example fake-session-lock --example fake-session-lock-recovery
```

##### 手動で各clientを操作する場合 (スクリプトを使わない場合)

1. **primary owner** を起動して `locked` まで進めます。

   ```bash
   cd ~/Compositor
   export WAYLAND_DISPLAY=wayland-nexus-0
   FAKE_SESSION_LOCK_STATE=/tmp/fake-session-lock.state \
     ./target/release/examples/fake-session-lock
   ```

2. primary owner を **kill** します (`Ctrl-C` / `kill`)。Compositor は
   session を locked のまま維持し (black fallback)、
   `session_lock_recovery_available: true` を公開します。
   (既定の `fake-session-lock` は lock 確定後に自動終了するので、その時点で
   kill 済みです。`FAKE_SESSION_LOCK_HOLD_SECONDS=N` を付けると N 秒保持します。)

3. **recovery client** を起動します。lock surface へ recovery UI (token入力欄) が
   描画されます。

   ```bash
   cd ~/Compositor
   export WAYLAND_DISPLAY=wayland-nexus-0
   NEXUS_RECOVERY_STATE=/tmp/fake-session-recovery.state \
     ./target/release/examples/fake-session-lock-recovery
   ```

   対話モードでは token を打ち、Enter で確定します。自動操作には
   `NEXUS_RECOVERY_SCRIPT=unlock` / `wrong` / `hold` を使えます。

   **対話モードの前提**: `wl_keyboard` は global ではないので recovery client は
   `wl_seat.get_keyboard` 経由で keyboard を取得します。また keymap fd は
   SCM_RIGHTS で受け取った **sender と同じ open file description** を共有して
   いるため、file offset も共有されます。recovery client は 0 へ seek してから
   event の `size` バイトだけ読んで keymap を解釈します (さもなくば keymap が
   空になり、token 入力が解釈できません)。状態ファイルに
   `keymap=true` が現れることで「keymap を受領して解釈できた」ことを確認できます。
   **合成入力 (`POST /api/input`) は lock 中に意図的に drop される** ため、
   token 入力の自動検証はできず、実キーボードによる目視確認に委ねます。
   実キーボードの入力は compositor の seat 経由で lock surface の client へ
   配送されるため、terminal には echo されません (入力できたかは画面上の
   ● の個数で確認)。
   **入力バッファには token の実文字だけが入ります**: `Enter` / `Backspace` /
   `Esc` は文字ではなく操作なので文字数に数えません (状態ファイルの `typed=`
   は実文字数)。`Backspace` は直前の1文字を削除します。token が違うと
   `Authentication failed` が出て入力欄はクリアされるので、そのまま打ち直せます。

期待:

- **両出力** のlock surfaceへ recovery UI が描画されること (片出力だけ、という
  状態にならないこと)。
- recovery client へ引き継いだ後、`/api/stats/frame` の
  `session_lock_owner` が `recovery`、`session_lock_owner_generation` が1以上、
  `session_lock_recovery_available` が `false` (现任ownerが生きている) になること。
- recovery client を **切断** しても、session は **unlock されず**
  (`session_locked: true` のまま) black fallback で維持されること。
  `session_lock_recovery_available` が `true` へ戻り、次の recovery client が
  引き継げること。
- **誤ったtoken** では unlock されず、session が locked のまま維持されること。
- **正しいtoken** では `unlock_and_destroy` が送られ、`session_locked: false`、
  `session_lock_owner: "none"` へ戻り、lock前のfocusが復元されること。
- owner 生存中 (primary が生きている状態) の二重 lock は `finished` で拒否され、
  `session_lock_owner` は `primary` のままであること。

参考: `examples/fake-session-lock-recovery.rs` の状態ファイル
(`NEXUS_RECOVERY_STATE`) には `status` (`locked`/`rejected`/`unlocked`/`held`)、
`locked`/`finished`/`rejected`/`unlocked`/`surfaces` が出力されます。

#### 客観検証 (スクリプト)

目視が不要な範囲は `scripts/device-verify/session-lock-recovery-check.sh` で
客観判定できます (実 DRM backend なので physical present を伴います)。

```bash
cd ~/Compositor
nix develop --command bash scripts/device-verify/session-lock-recovery-check.sh
```

判定6項目:

| # | 判定 | 観測 |
|---|---|---|
| 1 | primary owner でlockできる | `session_lock_owner=primary` / `session_locked=true` |
| 2 | ownerの死亡後もlockedのまま引き継ぎが募集される | `session_locked=true` / `session_lock_recovery_available=true` |
| 3 | recovery clientがownerを引き継げる | `session_lock_owner=recovery` / `session_lock_owner_generation>=1` / `session_lock_recovery_available=false` |
| 4 | recovery clientの切断でもunlockされない | `session_locked=true` / `session_lock_recovery_available=true` へ戻る |
| 5 | 正しいtokenでunlockできる | `session_locked=false` / `session_lock_owner=none` |
| 6 | 誤tokenは拒否される | 状態ファイルが `status=rejected` / `session_locked=true` のまま |

**実機客観計測 (2026-12-07, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0
1920x1080)**: 判定6項目すべて PASS。primary owner で lock した直後は
`session_lock_owner=primary`、owner を kill すると `session_locked=true` を
保ったまま `session_lock_recovery_available=true`、recovery client は
`session_lock_owner=recovery` / `session_lock_owner_generation=3` /
`session_lock_recovery_available=false` へ引き継ぎ、recovery client を kill
しても `session_locked=true` のまま `session_lock_recovery_available=true` へ
戻り、正しい token では `session_locked=false` / `session_lock_owner=none` へ
復帰、誤 token は `status=rejected` で `session_locked=true` のまま維持された。

残るのは **目視確認** (recovery UI の描画・token入力・unlock復帰) だけ。

### 9.3 pointer-constraints (focus/region/relative motion)

```bash
export WAYLAND_DISPLAY=wayland-nexus-0
FAKE_POINTER_CONSTRAINTS_STATE=/tmp/fake-pointer-constraints.state \
  ./target/debug/examples/fake-pointer-constraints
```

期待:

- target surfaceへpointer focusが入るまでは `locked` が到着しないこと。
- lock発動後、clientは `wl_pointer.motion` を受け取らないこと。
- mouseを動かしても `zwp_relative_pointer_v1.relative_motion` のdeltaは維持されること。
  absolute入力から算出したdeltaもrelative-pointer eventとして残ること。
- focusを別surfaceへ移すproposalでlockをbypassできず、absolute位置も動かないこと。
- targetのunmap/destroy後は拘束が解除され、通常のpointer motionへ戻ること。
- `FAKE_POINTER_CONSTRAINTS_MODE=confined` ではactivationに使った領域内absolute
  motionは正当に転送されます。領域外 proposalではabsolute位置を保持して
  `wl_pointer.motion`を抑止しますが、clipping前のrelative deltaは維持されること。

subsurfaceをleaf focus対象にしたclientも実機で確認します。

```bash
export WAYLAND_DISPLAY=wayland-nexus-0
FAKE_POINTER_LEAF_STATE=/tmp/fake-pointer-leaf.state \
  ./target/debug/examples/fake-pointer-leaf
```

期待:

- XDG root上、(100,100) から200x200のsubsurfaceへポインタ已进入ると
  `wl_pointer.enter` がrootではなくsubsurfaceへ届くこと。
- constraint request前はsubsurface-localの `wl_pointer.motion` が届き、
  座標が概ね `(100, 100)` であること。
- focus/region条件成立後に `locked` が届き、lock後はabsolute
  `wl_pointer.motion` が停止すること。
- F4: surface Aで開始したclick/DnD grabを保持したまま、surface Bをunmap/destroy
  してもgrab Aが解除されないこと。surface A自身がunmap/destroyされた時だけ
  対象grabが解除されることを確認する。session-lock開始時はglobal isolationとして
  pre-lock grabをすべて解除する既存動作も変わらないこと。

### 9.4 output-management

```bash
export WAYLAND_DISPLAY=wayland-nexus-0
FAKE_OUTPUT_MGMT_SCENARIO=lifecycle \
  ./target/debug/examples/fake-output-mgmt
```

期待:

- `zwlr_output_manager_v1` が `wayland-info` に現れること。
- `fake-output-mgmt` が全headとmodeを列挙でき、接続中headの現在modeを使う
  Test/Applyが `succeeded` になること。Apply後はhead変更と新しい `manager.done`
  が通知されること。
- configurationでは **全headをちょうど一度ずつ** enableまたはdisableすること。
  duplicate/omitted head、Test/Apply後のrequest、property重複、別headのmode指定は
  protocol errorになること。
- manager serialより古いconfigurationは `cancelled` になること。
- **hardware mode変更**は `NEXUS_DRM_HARDWARE_MODESET=1` のときだけ
  connectorが持つmodeへ切り替わります (opt-inなし・connectorに無いmode・
  custom mode・commit失敗・5秒timeoutはいずれも `failed` になり、旧modeへ
  戻します)。
- **physical output disable** (D-2) は `NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1` の
  ときだけ connector を物理停止します。opt-inなし・kernel commit失敗・
  atomic非対応はいずれも `failed` になり、誤って「変更成功」にしないこと。
  headless/winit は software 相当 (Space の unmap/map ＋ `wl_output` global の
  破棄/再生成) で常に成功します。
- **monitor transform 変更** (D-3) は `NEXUS_DRM_HARDWARE_TRANSFORM=1` の
  ときだけ成功します。opt-inなしは `failed` (誤ったsuccessにしない)。
  headless/winit は software 相当で常に成功します。
- custom modeの寸法不正、負のrefresh、0/負のscaleがprotocol errorになること。
  refresh `0` (unspecified) は正当値として受理されること。未知のtransform enumは
  `invalid_transform` ですが、generated clientは未知enumを生成できないため、
  この境界はraw-wire E2Eではなく単体テストで検証しています。
- 0.5〜4.0のscaleは受理されること。範囲外の正のscaleはconfiguration `failed` で、
  誤ったsuccessにならないこと。
- manager client切断後もserver recordが回収され、多数の切断後も新しいclientが
  `manager.done` を受信できること。
- `manager.stop` 後はmanagerへ `finished` が届き、client側proxyもinvalidになること。
  monitorが unplugされたわけではないため、残存head/modeへ `finished` は届かず、
  head/mode resourceもinvalid化されないこと。
- 1clientのmanager上限を超えると超過分へ `finished` が届き、server resourceも
  invalid化されること。 accepted managerは有効なままであること。
- monitor/outputの追加・削除時にserialが進み、removed headへ `finished`、
  added headの再広告と新しい `manager.done` が届くこと。変更前のconfigurationは
  `cancelled` になること。

回帰clientは2出力以上が必要です。`NEXUS_HEADLESS_OUTPUTS=2` のheadless環境では
lifecycle期待値が `succeeded,succeeded,succeeded,cancelled,failed` になります
(disable要求の `Test` は適用可否の検査だけなので `succeeded`)。
headless hotplugは回帰専用hookです。Compositorへ
`NEXUS_HEADLESS_HOTPLUG_CONTROL=/tmp/nexus-hotplug-count` を設定し、client側では
`FAKE_OUTPUT_MGMT_HOTPLUG_CONTROL` へ同じpathを指定して
`FAKE_OUTPUT_MGMT_SCENARIO=hotplug` を実行すると、clientが出力数を一時的に
+1/元へ変更してhead add/removeを検証します。Compositor側のhook未設定では
runtime hotplug通知は無効です。

#### physical output disable の実機確認 (D-2)

```bash
# compositor は NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1 付きで起動済み
bash scripts/device-verify/disable-check.sh

# 2枚目の出力 (HDMI) を対象にする
NEXUS_DISABLE_HEAD_INDEX=1 bash scripts/device-verify/disable-check.sh
```

client を直接叩く場合:

```bash
# disable だけ ( compositior 側に disable 状態が残る)
WAYLAND_DISPLAY=wayland-nexus-0 \
  FAKE_OUTPUT_MGMT_SCENARIO=disable \
  FAKE_OUTPUT_MGMT_DISABLE_PHASE=disable \
  ./target/release/examples/fake-output-mgmt

# disable 中の /api/outputs を確認 (対象出力が消える)
curl -H "X-Nexus-Token: $NEXUS_BRIDGE_TOKEN" http://127.0.0.1:3940/api/outputs

# 再 enable ( compositor 側へ戻す)
WAYLAND_DISPLAY=wayland-nexus-0 \
  FAKE_OUTPUT_MGMT_SCENARIO=disable \
  FAKE_OUTPUT_MGMT_DISABLE_PHASE=enable \
  ./target/release/examples/fake-output-mgmt
```

期待:

- `Apply` が `succeeded` になり、対象headの `enabled` が `0` になること。
- 対象出力の `wl_output` globalがWaylandから消えること (別clientが
  `wl_registry.global_remove` を受け取る)。
- `GET /api/outputs` に対象出力が含まれないこと。
- 再 `enable` の `Apply` が `succeeded` になり、headの `enabled` が `1` へ戻り、
  `wl_output` globalと `/api/outputs` の出力が復活すること。
- disable/enable と同じconfigurationで mode変更を重ねる指定は `failed`
  (順序とkernel commitの境界が衝突するため) になること。
- opt-in無しで起動したcompositorでは `Apply` が `failed` になり、出力が
  disableされたまま (誤ったsuccessにならない) であること。

実機客観計測 (2026-12-05, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0
1920x1080): `scripts/device-verify/disable-check.sh` の判定7項目すべて PASS。
eDP (head index 0) と HDMI (head index 1) の両方で disable の `Apply` が
`succeeded`、headの `enabled` が 0 へ、`wl_output` global と `/api/outputs` から
出力が消え、再 enable で復活した (出力の並びも disable 前と同一)。connector は
disable 後も `connected` のまま (kernel 側の停止は `CRTC_ID`/`ACTIVE` で表現される)
で、compositor は生存しもう一方の画面も描画し続けた。opt-in 無し起動でも
disable の `Apply` は `failed` で、出力は disable されず両画面とも `connected`
のままであることを確認。

**目視確認が必要なのは「画面が物理的にどう見えるか」の部分だけ** (Wayland 側の
消滅は上のスクリプトが客観判定済み)。`disable-check.sh` は disable→再 enable を
約0.1秒で往復するので目視では何も見えないため、専用スクリプト
`scripts/device-verify/disable-manual.sh` を使う (disable 状態を既定20秒保持
してから再 enable する):

```bash
bash scripts/device-verify/disable-manual.sh

# HDMI を対象にする / 保持時間を30秒にする
NEXUS_DISABLE_HEAD_INDEX=1 NEXUS_DISABLE_HOLD_SECS=30 \
  bash scripts/device-verify/disable-manual.sh
```

見るべき点:

1. disable した出力の monitor が**消灯**する (外付け monitor は OSD に
   「No Signal」、内蔵 eDP は OSD が無いので真っ暗)。消灯せず最後の1フレームの
   ままフリーズする monitor があり得る (要報告)。
2. もう一方の出力は通常描画を続ける (BAR / DOCK / 窓が動き続ける)。
3. 再 enable で monitor が再同期して画面が戻り、BAR (上端・両画面共通) と
   DOCK (下端・HDMI専用) が正しい画面に戻り、窓の位置も元通り。

目視確認の実施結果 (2026-12-05, ユーザー実施): 内蔵 eDP (head index 0) と外付け
HDMI (head index 1) の **両方** で `disable-manual.sh` を実行し、判定 **A (対象
画面が消灯)** を確認した。他画面の描画停止・復帰後の BAR/DOCK/窓のずれは無し。

#### hardware mode set の実機確認 (D-1)

`NEXUS_DRM_HARDWARE_MODESET=1` 付きで起動した実機では、kernelのmodeset
(atomic commit) まで待って `succeeded` を返すことを確認できます。

```bash
# compositor は NEXUS_DRM_HARDWARE_MODESET=1 付きで起動済み
bash scripts/device-verify/mode-check.sh

# 2枚目の出力 (HDMI) を対象にする
NEXUS_MODE_HEAD_INDEX=1 bash scripts/device-verify/mode-check.sh

# 解像度が異なるmodeへ切り替える (出力サイズの判定も有効になる)
NEXUS_MODE_HEAD_INDEX=1 NEXUS_MODE_TARGET=1680x1050 \
  bash scripts/device-verify/mode-check.sh
```

client を直接叩く場合:

```bash
WAYLAND_DISPLAY=wayland-nexus-0 \
FAKE_OUTPUT_MGMT_SCENARIO=mode-change \
FAKE_OUTPUT_MGMT_MODE_EXPECT=succeeded \
FAKE_OUTPUT_MGMT_MODE_RESTORE=1 \
  ./target/release/examples/fake-output-mgmt
```

期待:

- 広告されたmode一覧 (`FAKE_OUTPUT_MGMT_SCENARIO=readback`) に現在以外のmodeが
  あること (connectorが持つmodeが全て広告される)。
- `Test` と `Apply` が `succeeded` になり、current mode が新しいmodeへ更新
  されること (実画面解像度も随之で変わる)。
- **判定は mode identity で行う。** 解像度が同じでもrefreshが違うmodeは別の
  mode なので「変更あり」と判定する (eDP/HDMI は 1920x1080 の modeを複数持つ)。
- 出力サイズが変わるmodeを選んだ場合だけ、`GET /api/outputs` の `w`/`h` も
  新しいmodeへ更新される (同解像度のmodeではサイズ判定は SKIP)。
- `FAKE_OUTPUT_MGMT_MODE_RESTORE=1` で元のmodeへ戻せること (恒久的な変更を残さない)。
- opt-in無しで起動したcompositorでは `Test`/`Apply` とも `failed` になり、
  current modeと出力サイズが変わらないこと。

実機での客観計測結果 (2026-12-05) は「実DRM hardware mode set (D-1, 2026-12-05)」
節に記録しています。

#### monitor transform の実機確認 (D-3)

`NEXUS_DRM_HARDWARE_TRANSFORM=1` 付きで起動した実機では、kernelのatomic commit
(plane rotation / renderer回転) まで待って `succeeded` を返すことを確認できます。

```bash
# compositor は NEXUS_DRM_HARDWARE_TRANSFORM=1 付きで起動済み
# client binary は Wayland ライブラリを動的リンクするため runtime shell 内で実行する
nix develop .#runtime -c bash scripts/device-verify/transform-check.sh

# 2枚目の出力 (HDMI) を対象にする
NEXUS_TRANSFORM_HEAD_INDEX=1 \
  nix develop .#runtime -c bash scripts/device-verify/transform-check.sh

# 回転角度を指定する (90 / 180 / 270)
NEXUS_TRANSFORM_HEAD_INDEX=1 NEXUS_TRANSFORM_TARGET=90 \
  nix develop .#runtime -c bash scripts/device-verify/transform-check.sh
```

client を直接叩く場合:

```bash
WAYLAND_DISPLAY=wayland-nexus-0 \
  FAKE_OUTPUT_MGMT_SCENARIO=transform \
  FAKE_OUTPUT_MGMT_TRANSFORM_EXPECT=succeeded \
  FAKE_OUTPUT_MGMT_TRANSFORM_TARGET=90 \
  FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE=1 \
    ./target/release/examples/fake-output-mgmt
```

期待:

- `Test` と `Apply` が `succeeded` になり、headの `transform` が新しい値へ
  更新されること (`zwlr_output_head_v1.transform`)。
- `GET /api/outputs` の `w`/`h` が **post-transform** の logical size になること
  (90/270度では幅高が入れ替わる)。scene (窓・layer・cursor) も同じ座標系に
  なるため、pointer routing と IME caret も整合する。
- **overlay DOM は source space (mode.size) のまま**焼かれ、描画時に回転する。
  そのため HTML 内の `vw`/`vh` や固定px配置は回転前サイズを基準に組まれる
  (これは Wayland の overlay と同じ「source space」契約)。
- `FAKE_OUTPUT_MGMT_TRANSFORM_RESTORE=1` で元のtransformへ戻せること
  (恒久的な変更を残さない)。
- opt-in無しで起動したcompositorでは `Test`/`Apply` とも `failed` になり、
  headのtransformも出力サイズも変わらないこと。
- transform変更とmode変更 / enable・disable の併用は `failed`
  (kernel commit の境界が衝突するため) になること。

座標系の注意:

- `wl_output.transform` は **monitor transform** であり、Wayland logical space
  は **post-transform** です (smithay の `Space::output_geometry` と
  `xdg_output.logical_size` はどちらも回転後のサイズ)。
- 実機の connector は `panel orientation` (immutable) を持つだけなので、
  userspace が補正する。本機 i915 では CRTC の `__ROTATION` が無いため
  hardware rotation は primary plane の `rotation` property を使い、
  **180度のみ** plane rotation (framebuffer 寸法が mode と一致する条件)、
  90/270度は renderer (software) 側の回転になる。primary plane が
  `rotation` property を持たない場合は 180度も renderer 側へ落ちる
  (kernel は rotation を無視して commit するだけなので、そのままでは
  「回転しないのに `succeeded`」という誤った success になる)。
- 回転出力では HW cursor plane がカーソル画像を回転しないため、カーソルは
  scene へ焼く (二重描画を避けるため HW cursor plane には渡さない)。

実機客観計測は `scripts/device-verify/transform-check.sh`、目視確認用の
保持スクリプトは `scripts/device-verify/transform-manual.sh` を使う。

実機客観計測結果 (2026-12-06, 2画面 DRM / eDP=0,0 1920x1080 +
HDMI=1920,0 1920x1080): `scripts/device-verify/transform-check.sh` の
判定10項目が **eDP / HDMI × 90 / 180 / 270度 の全6組み合わせで PASS**。

- opt-in (`NEXUS_DRM_HARDWARE_TRANSFORM=1`) 付きで起動しているとき、Test と
  Apply がともに `succeeded` になり、head の transform が新しい値へ更新された。
- 90/270度では出力の logical size が post-transform (1080x1920) へ変わり、
  180度では 1920x1080 のまま (寸法が変わらない) だった。
- 元の transform へ復元でき、復元後に出力サイズが元へ戻った。
- compositor のログに `output transform succeeded` が記録された。
- connector の `panel orientation` は `Normal` だった (初期 transform は Normal)。
- primary plane は `rotation` property を保持しているため、180度は hardware
  plane rotation が使われる (capability warning は出ない)。
- **opt-in 無しで起動**した場合は transform 変更の Test/Apply がともに
  `failed` になり、head の transform も出力サイズも変わらないことを確認
  (software fallback。誤った success を返さない)。

目視確認 (pointer routing / logical size / IME caret) は
`scripts/device-verify/transform-manual.sh` を使う (ユーザー実施)。

```bash
# 内蔵 eDP (head index 0) を90度回転して20秒保持してから戻す
nix develop .#runtime -c bash scripts/device-verify/transform-manual.sh

# 外付け HDMI (head index 1) を対象にする
NEXUS_TRANSFORM_HEAD_INDEX=1 \
  nix develop .#runtime -c bash scripts/device-verify/transform-manual.sh
```

目視確認の実施結果 (2026-12-06, ユーザー実施): eDP / HDMI の **両方** で
`transform-manual.sh` を実行し、判定 **A (画面が回転し、レイアウトも回転して
いる)** を確認。

- 画面全体が回転し、BAR (上端・両画面共通) / DOCK (下端・HDMI専用) / 窓が
  出力外へはみ出さず配置が保たれた。
- 赤い `OVERLAY` の四角も出力外へはみ出していない (overlay は source space
  で焼かれるため、位置は回転前サイズ基準になる)。
- ポインタを端まで動かしても座標の向きが反転しなかった。
- IME の入力欄でキャレットが入力位置と同じ向き・位置にあった。
- 復元後に元の向き・配置へ戻り、もう一方の画面は最後まで通常描画を続けた。

これで D-3 の完了条件「回転した monitor で pointer routing / logical size /
IME caret が一致する」を満たした。

### 9.5 page-flip timing / tearing / surface-tree描画順

- DRM版的page flipはqueue受理ではなく `DrmCompositor::frame_submitted()` の
  vblank完了をpresent境界にすること。
- 高速な動画/terminal scrollでtearing (上下端の時刻ずれ) がないこと。
- `RUST_LOG=nexus_compositor=debug` で起動した場合、`DRM: present ... latency=...ms`
  のqueue→vblank acknowledgement latency logを確認し、各CRTCで1 refresh周期を
  著しく超えた待ちが連続しないこと。
- `/api/stats/frame` のaggregate `fps` が安定し、frame callbackが
  present完了後に進むこと。APIはmonitor別FPSを個別公開しないため、
  各refresh周期の判断はvblank latency logと実画面で行います。
- session-lock中もlock frameが両出力でvblank完了後に進むこと。
- F2: XDG root surface、そのchild subsurface、rootと重なるoverlay subsurfaceを
  描画するclientで `root < child < overlay` の前関係になること。旧実装の
  `child < overlay < root` (rootが全面を隠す) になっていないことを確認する。
- XDG popupとlayer-shell popupはそれぞれのparentより前面、popup親子ではchildが
  parentより前面に出ること。複数windowのz-orderと複数layerのz-orderは、
  surface-tree修正前と変わらないことを確認する。
- X11 fallback、IME候補、session-lock surfaceにもsubsurface/複数候補がある
  場合は、各surface tree内がbottom-to-top、IME候補間は挿入順で前面になること。
- F2 closing stack: 3窓をA（背面）→B（中央）→C（前面）の順に重ね、Bだけを
  closeした間もBがAより前、Cより後であること。close直後に全closing windowを
  live windowの最後へ置くとBがCを覆うため、実画面でも順序を目視確認する。
  closing終了後はBが完全に消え、AとCだけがlive slotに残ることも確認する。
- F2 dead role: toplevel role破棄と同時に、そのsurfaceへのxdg activationを
  要求してもdead windowをfocus/activeへ戻さないこと。残存live windowの
  active stateは維持されます。
- F2 activation: live windowへのxdg activationで、そのwindowがstack topへ上がり、
  `Activated` stateを含むconfigureがclientへ届くこと。`/api/windows`のactiveも
  更新されます。active windowをcloseした時の残存windowへのfocus fallbackは
  stack slotを変えず、closing windowの旧slotより上へ移動しないこと。
- F2 XDG role validation: 同梱したpatched Smithay 0.7.0で、roleを持つ
  `wl_surface`への`xdg_wm_base.get_xdg_surface`が
  `xdg_wm_base.error.role`、同じ`xdg_surface`のlive role二重生成が
  `xdg_surface.error.already_constructed`でfatal errorになること。旧role objectを
  destroyした後の同一role再生成は許可されること。

  ```bash
  export WAYLAND_DISPLAY=wayland-nexus-0
  FAKE_INVALID_XDG_ROLE_STATE=/tmp/fake-invalid-xdg-role.state \
    ./target/debug/examples/fake-invalid-xdg-role
  ```

  このlocal dependency patch群はXDG role validationとordered text-input focus
  transitionを対象とし、F5の`LayerMap`丸め順は変更しません。

---

## 判定

| # | 項目 | 期待 |
|---|---|---|
| 1 | DRM 出力数 | 2 |
| 2 | `/api/outputs` | 2件・座標/解像度/scale あり |
| 3 | 画面表示 | 両屏幕上、内容が異なる |
| 4 | `/api/debug` overlays | 2件・hash が異なる |
| 5 | 片方差替え | 他方は不変 |
| 6 | `overlay_renders` | 静止HTMLなら増殖しない |
| 7 | CPU | idle で高値にならない |
| 8 | `NEXUS_SCALE=1.5` | オーバーレイ/方眼が scale 倍で拡大されない・画面中央にある |
| 9 | `grim -o <出力>` | PNG が物理pxサイズ (1920x1080)・2枚が別内容 |
| 10 | multi-output座標 | window/layer/cursor/IME/Marksがglobal座標で一致 |
| 11 | session-lock | pendingはblack-only・全出力present後`locked`・次frameからlock content・lock中のscreencopyは即時lock frame・surface resource破棄はfallback・pending切断/破棄はabort/再試行・locked切断はblack fallback維持 |
| 12 | pointer-constraints | focus/region後activation・locked/confinedともabsolute停止/relative維持 (activation時の領域内motionは正当)・XDG subsurfaceはleaf focus/leaf-local motion |
| 13 | output-management | 全headを一度ずつ設定・current modeのtest/apply成功・staleはcancelled・未対応変更/scaleはfailed・切断後manager record回収・manager stop/capacityのdestructor invalidation・hotplug head add/remove通知・(opt-in時) hardware mode切替の succeeded と実mode反映 |
| 14 | page-flip timing | vblank完了をpresent境界・tearing/遅延なし |
| 15 | F1/F3 absolute入力 | deviceが対応connector出力へ写像・device別履歴・初回delta 0 |
| 16 | F2 surface-tree描画順 | root < child < overlay、X11/IME/session-lockもgroup内bottom-to-top、popupはparentより前面、window/layer z-order不変、closing windowは元のslotを保持してexpiry後に消滅、dead roleはactivation対象外、activationはActivated configureを送ってtopmost化、closing active fallbackはraiseしない |
| 17 | F4 grab cleanup | 別surface開始grabはtarget cleanupで維持、対象surface開始grabのみ解除 |
| 18 | F2 XDG role validation | role付きsurfaceの`get_xdg_surface`は`xdg_wm_base.error.role`、live roleの二重生成は`xdg_surface.error.already_constructed`、旧role object破棄後の同一role再生成は許可 |
| 19 | startup scene ID | `/api/outputs`と設定評価時`Nexus.outputs()`の2件が正のunique ID。unplug/replugは新ID、resizeはID維持 |
| 20 | UiScene/IME diagnostics | `/api/state`の`uiScenes`が2件、global focusは高々1件、`overlayIme`のclient/server/targetがconsistent |
| 21 | DOM/focus/IME cleanup | `setText`=literal、`setHtml`=markup、直後のhit-testが新tree、focused input削除/disableでfocus+IME解除、global focus所持中のsource置換でも解除、overlay disableでtransaction/animation停止 |
| 22 | hotplug/resize ordering | detach/attachとviewport更新が後続inputより先。removed outputへstale inputをrouteしない |
| 23 | transform contract | 広告transformとpointer/DOM/IME routingが一致、90/270で寸法交換、Winitのrenderer-only flipは広告へ混在しない。physical hardware transformはD-3で実機客観計測・目視確認とも完了 (opt-in) |
| 24 | external IME virtual-key routing | focused sceneのEnglish/Shift/Japaneseは各1回だけ入力、releaseで文字が増えない。logical inputの境界はpress/releaseの対なので、同一timestampのrelease/press対も別入力として1文字ずつ挿入する (Fcitx 5.1.23のauto-repeat相当)。press無しの孤立release (IME消費経路) はapplication listenerへ漏らさない。timestampが異なるrepeat pressは複数文字を維持する。左右sceneへfocus移動しても値とfocus inputを保持し、focus解除後のvirtual keyはapplication focusへlogical inputごとにpress/release各1回だけfallbackする。scene UI (interactive要素) のclickはbackground clickとしてwindowをblurせず、application keyboard focusを保持する |
| 25 | テーマ (E-3) | global変更が即時反映、出力別patchは対象出力だけ、global変更後もper-outputは相対追従、空patchで解除、不正色は拒否、`/api/theme` と `/api/state` の `theme.effective` が整合、`theme-changed` イベントが届く |
| 26 | 通知 / OSD (E-5) | 通知は出力の**右下**に段積みされて**overlay より前面**に描画される、`output`指定は対象出力だけ・省略時は**追加した時点の**アクティブ出力へ固定 (ポインタ移動で画面間を移らない)、出力あたり3件まで表示し余りはqueue (前面を消すと昇格)、`ttlMs`切れでstateとsceneの両方が消える、不正specは拒否、通知は入力を奪わない、テーマ切替にアクセント色が追従する |

#1〜#26がclearなら、このchecklistのP0 protocol/DOM/UiScene項目は完了です。
ただしphysical connector hotplug は別項目で未検証であり、ここをclearしただけで
「physical 2画面検証完了」とは記録しません。1つでも落ちた項目は
`/tmp/nexus-2screen.log` と上記JSONを添えて報告する。
(DRM hardware mode切替は opt-in で実装済み。実機客観計測は
`scripts/device-verify/mode-check.sh` の結果をこの節に追記する。
physical output disable (D-2) と実monitor transform変更 (D-3) も opt-in で
実装済みで、実機客観計測・目視確認とも完了済みです。)

### 残存P0監査 F1〜F5

> 未実施の入力経路 (absolute device、grab × DnD、XDG popup 親子menu、
> layer-shell、IME 候補窓) の再現手順と期待結果は
> [実機入力検証手順](input-verification.md) に分離しています。

| ID | 判定 | 根拠commit | 確認済み | 残課題 |
|---|---|---|---|---|
| F1 | 修正済み | `2ed5350` | output別origin/transform/logical寸法とDRM device関連付けのunit test | 実機には対象外のtablet-tool pen以外にabsolute pointer/touch deviceがなく、実absolute入力は未検証。relative mouse/touchpadの境界移動はPASS |
| F2 | 修正済み | `e4685d9`, `280e071` | surface group bottom-to-top、closing stack、activation configure/topmost、dead role、XDG role validationのunit/E2E | closing stackの実画面slot保持はPASS。XDG popup親子menuの実操作は残課題 |
| F3 | 修正済み | `2ed5350` | device別absolute履歴、初回delta 0、synthetic分離のunit test | 複数absolute device同時使用は未検証。tablet-tool penは対象外 |
| F4 | 修正済み | `c37a08d` | grab開始surface別cleanup decision matrixのunit test | pointer-constraintsの実mouse motion停止/解除はPASS。click grabとclient DnD併用は別途未検証 |
| F5 | 既知制限 | fix commit未作成 | fractional-scaleの1px差を許容する実機checkへ反映 | Smithay 0.7.0の`LayerMap` scale→round→transformと`Space` transform→scale→ceilの差で最大1px。application側からはprivate geometryを補正できない |

F5の1px既知制限を除くF1〜F4は自動回帰まで実装済みです。構造的なunit coverage
と、実compositor/pixel/実DRM integration coverageは下列の件数どおり分離して
記録します。

## P0自動回帰baseline (2026-12-01)

現時点のbaselineはdefault unit **411**、DRM feature込みunit **429**、
full integration E2E **398**です。実機の画面・vblank/page-flipは下の「実測結果」及
ユーザー実施チェックと分離し、default/DRM release buildもbaselineとして確認済みです。

- `cargo test --locked`: **411 passed / 0 failed**（default unit。確認済み）
- `cargo test --locked --features drm`: **429 passed / 0 failed**（DRM feature込みの
  構造的unit。確認済み）
- `tests/e2e.sh`: **398 passed / 0 failed**（実compositor/pixelを含むfull
  integration E2E。確認済み。CI 側は Alacritty が無い環境のため1項目が SKIP となる
  → 397 passed / 1 skipped）。このうち対象UiScene E2Eは **27 passed / 0 failed** を
  確認済みです。UiSceneはstartup/config-time scene ID、scene-local DOM、
  global focus/IME切替、focused input削除・disable、overlay disable cleanup、
  hotplug/resize orderingを検証します。virtual-keyboard routingは別セクションで
  English/Shift/Japanese、logical input境界 (press/releaseの対)、Fcitx 5.1.23の
  auto-repeat再現、IME消費経路の孤立release、異なるtimestampのrepeat、余分なrelease、
  application fallback、scene UI clickによるapplication keyboard focus保持を検証します。
- `tests/drm-session-lock-screencopy.sh`: **1 passed / 0 failed**（実DRM専用。
  2出力それぞれでlock中の`grim`が即時完了し、black lock frameを返す）
- vendored Smithay: `cargo test --manifest-path third_party/smithay/Cargo.toml --locked --lib`
  は **71 passed / 0 failed**。Nix shellでは`pkg-config --variable=libdir xkbcommon`の
  pathを`LIBRARY_PATH`へ渡して実行します。
- 2026-12-01 baselineでは `cargo fmt --check`、default/DRMの
  `cargo check --all-targets`と`cargo clippy --all-targets -- -D warnings`、
  default/DRM release build、`scripts/headless-smoke.sh` **5 passed / 0 failed** が
  成功済みです。
- deno_core 0.412の構文検証isolateはTokio context内で生成・実行します。context外で
  生成するとV8の遅延GCタスクが`process::abort()`するため、parallel unitの
  非再現SIGABRTを回避する回帰testを追加済みです。

### ユーザー実操作確認 (2026-11-28, external IME)

実機 (release build) でのexternal IME入力をユーザーが実キーボードで操作して
確認しました。**日本語入力 (mozc) は正常に動作**し、1入力が複数文字に化ける
现象・releaseの漏出も再現していません。

| 実操作 | 判定 | 確認内容 |
|---|---|---|
| 日本語 (mozc) の入力・変換・commit | PASS | `Commit("あいう")` が入1回につき1回だけ。preedit/clear/commitの順序も正常 |
| 文字編集 (Backspace) | PASS | sceneのtext inputで Backspace が有効に動作 |
| scene focus への排他route | PASS | 物理キーはfocused sceneへrouteされ、対応releaseはapplication listenerへ漏れない |

- compositor log (`overlay IME apply`) で `Preedit("あ")` → `Preedit("あｂ")` →
  `Commit("あいう")` を確認。1入力で複数文字に化けていません。
- application listener (`fake-keyboard-listener`) は keyPresses=0 / keyReleases=0。
  sceneが消費したkeyのreleaseがapplicationへ漏れていません。
- 自動検証 (`scripts/ime-verify.sh`) は **3 passed / 0 failed**
  (English tap +1文字、長押し1.2秒で27文字、Japanese tap +3 bytes)。
- HDMI unplug/replug の実操作は 2026-11-28 に完了しました (下の節)。

### ユーザー実操作確認 (2026-11-28, HDMI unplug/replug)

ユーザーが実機でHDMIケーブルを抜き (約10秒) 、差し直しました。修正前の
「 replug 後に赤い `config error` バナーが出る」現象は再現しません。

| 実操作 | 判定 | 確認内容 |
|---|---|---|
| HDMI unplug | PASS | `DRM: output nexus-drm-HDMIA-1 disconnected` → `ui scene detached: output=nexus-drm-HDMIA-1 scene=3`。ERROR/panic 0件 |
| unplug中のsource policy | PASS | `overlay source policy: retaining per-output sources for detached outputs: nexus-drm-HDMIA-1`。専用overlayのsourceは消えない |
| HDMI replug | PASS | 新しい `wl_output` を作り、scene IDは 3 → **4** へ再採番 (古いID/documentは復元しない) |
| replug後の画面 | PASS | HDMI画面は専用overlay (`PANEL 2 · nexus-drm-HDMIA-1`) のまま。`config error` バナーは出ない |
| 設定エラー状態 | PASS | `GET /api/errors` は count=0 / current=0。`overlaySources.perOutput` に両出力のentryが残る |

- 原因: (1) 設定エラーが「履歴リング」のみで保持され、再読込成功後も既定
  overlayの `config error` バナーに残っていた (2) connector切断時にper-output
  のoverlay source policyを捨てており、replug後に既定overlayへfallbackして
  古いエラーバナーが見えていた。
- 修正: `82a429b` (現在の設定エラーだけをバナー表示) と `55124ab`
  (detachでもper-output source policyを保持) で対応。自動回帰は unit 3件 +
  E2E 5件、CIもgreen。

### 実DRM output-management lifecycle (2026-11-23)

- `FAKE_OUTPUT_MGMT_SCENARIO=lifecycle`は
  `succeeded,succeeded,failed,cancelled,failed`で成功しました。current modeの
  Test/Applyは成功し、physical disable、未対応hardware mode、古いserialは
  それぞれ `failed`, `failed`, `cancelled` でした。
- Apply中の副作用としてeDP-1のlayoutが一度だけy=1へ移動しましたが、compositor
  再起動後にeDP-1 `(0,0)`、HDMI-A-1 `(1920,0)`へ復帰し、両captureもbaselineと
  完全一致しました。
- (2026-12-05) D-1でDRM hardware mode setを **opt-in** で実装しました。
  `NEXUS_DRM_HARDWARE_MODESET=1` 起動時はconnectorが持つmodeへ
  kernelのmodeset (atomic commit) して `succeeded` を返し、opt-in無しでは
  従来どおり `failed` (software fallback) です。実機客観計測は
  `scripts/device-verify/mode-check.sh` (結果はこの節の末尾に追記)。

### 実DRM hardware mode set (D-1, 2026-12-05)

実機 (2画面 DRM / eDP-1 `(0,0) 1920x1080` + HDMI-A-1 `(1920,0) 1920x1080`)で
`scripts/device-verify/mode-check.sh` を実行し、判定6項目すべて PASS でした。

| 対象 | 変更前 → 変更後 | 結果 |
|---|---|---|
| eDP-1 (head 0) | 1920x1080@30 → 1920x1080@60 (復元で 1920x1080@30 へ) | Test/Apply とも `succeeded`、`current_mode_changed=true`、復元成功 |
| HDMI-A-1 (head 1) | 1920x1080@60 → 1920x1080@240 (復元で 1920x1080@60 へ) | Test/Apply とも `succeeded`、`current_mode_changed=true`、復元成功 |
| HDMI-A-1 (head 1) | 1920x1080@60 → 1680x1050@60 | Test/Apply とも `succeeded`、`GET /api/outputs` の `w`/`h` も **1680x1050 へ変化**、1920x1080 へ復元成功 |

- 判定は **mode identity** (current_mode の resource id) で行う。eDP/HDMI は
  1920x1080 の modeを複数持つ (refresh違い) ため、解像度が同じでも別のmodeと
  判定する。代替modeが同解像度の場合は出力サイズの判定だけ SKIP になる。
- compositorのログには変更前後のmode (サイズ/refresh) が出る:
  `output-management: hardware mode set succeeded (nexus-drm-HDMIA-1: 1680x1050@60000 -> 1920x1080@60000)`。
- opt-in **無し** の起動 (別instance) でも `Test`/`Apply` とも `failed` になり、
  `current_mode_changed=false`・出力サイズ不変・ログに opt-in の行が無いことを
  確認しました (software fallback)。
- 計測は最後に元のmodeへ戻すため、**恒久的な状態変更は残しません**。
  判定には目視・物理ポインタは使わず、ログとAPIの公開値だけで成立します。
- **connector が広告する mode でも実 link が安定するとは限りません。** 実機では
  HDMI の 1920x1080@240 へ切り替えた直後 (約8秒後) に connector の link が落ちた
  ことが1回ありました (kernel が `disconnected` 判定)。compositor は eDP を
  維持したまま該当出力を unmap して生存し、compositor 再起動で HDMI が復帰しました。
  240Hz 切替を避けた測定 (HDMI 1680x1050@60 / eDP 1920x1080@60) では再現していません。
  実linkが安定する mode を選ぶ (`NEXUS_MODE_TARGET` で 60Hz のmodeを指定) ことを推奨します。

### 実DRM session-lock screencopy確認 (2026-11-23, `0a6fae6`)

- 修正前、lock描画のearly returnがscreencopy処理より手前にあり、lock中の
  `grim` requestがunlockまで保留されていました。解除後に通常overlayを含む
  通常frameが返る状態でした。
- `0a6fae6`で、DRMはlock-only scene textureから直接copyし、Winitはlock frameを
  offscreen textureへ描画してcopy後、同じtextureをwindowへblitするよう修正しました。
- Winit E2Eにはpending中にopaque black frameを取得する回帰を追加し、実DRM専用
  `tests/drm-session-lock-screencopy.sh`を追加しました。`31ac899`ではclient終了と
  server-side unlock処理の順序差を吸収するため、compositor APIのunlock状態を
  pollingします。
- 実機`deployed`のimplementation HEAD `0a6fae6`でdefault/DRM/debug examples build
  が成功しました。実DRM回帰は **1 passed / 0 failed** で、eDP-1とHDMI-A-1の
  両出力とも、12秒のlock保持中に`grim`がtimeout内に即時完了し、全pixelがblackの
  lock frameを返しました。
- lock中は`session_locked=true`, `session_lock_confirmed=true`,
  `session_lock_fallback_outputs=0`、両出力の`lock=Some` present evidenceと
  frame callback 2件を確認しました。unlock後は
  `session_locked=false`, `session_lock_confirmed=false`,
  `session_lock_fallback_outputs=0`へ復帰しました。
- unlock後の`grim -o` captureは両出力とも1920x1080で、eDP-1は
  `ac3c9af0278b1ba15ad7625da8bfc7e33f1c4e617391074d19f9ba880779442a`、
  HDMI-A-1は
  `8d997ae92bcf4f89f731af37af87c17104e833a529e05f9c0a99d2ab99c1c64a`となり、
  変更前baselineとbyte-for-byte一致しました。
- 上記はprotocol・present evidence・実captureの遠隔確認です。実画面でのlock
  content視認、pointer motion、page-flip/vblankは下記のユーザー実操作でPASSを
  確認しました。F1〜F4の残項目は引き続きユーザー実施項目です。

### ユーザー実操作確認 (2026-11-23)

ユーザーが実機で提示した5項目の実施結果は **すべてPASS** です。

| 実操作 | 判定 | 確認内容 |
|---|---|---|
| multi-output境界 | PASS | 通常窓とcursorを左右出力境界で移動しても飛ばない |
| session-lock | PASS | 両画面が同時に通常contentを隠した黒lock画面へ切り替わり、unlock後に復帰 |
| closing stack | PASS | A(青)→B(緑)→C(赤)でB close中もBのslotがAより前・Cより後を保持し、終了後にBが消滅 |
| pointer-constraints | PASS | constraint中のmouse motion停止と解除後の通常motion復帰 |
| page-flip/tearing | PASS | 動画/高速スクロール相当の実画面でtearingなし |

現実機には対象外の`ydotoold`以外にabsolute pointer/touch deviceがなく、F1/F3の
実absolute入力と複数device切替は未検証です。F4のclick grabとclient DnD併用、
XDG popup親子menu、layer-shell/IME popupの実操作も残課題として維持します。
physical connector hotplug は未検証ですが、physical output disable (D-2) と
実monitor transform変更 (D-3) は,opt-in付きで実機客観計測・目視確認とも完了
しており、headless ordering/unit testをphysical validationの代替としては
扱いません。
(DRM hardware mode切替は opt-in で実装済み。実機客観計測は
`scripts/device-verify/mode-check.sh` の結果をこの節に追記する。)

ユーザー操作終了後の`/api/stats/frame`は`session_locked=false`,
`session_lock_confirmed=false`, `session_lock_fallback_outputs=0`で、compositor
logにpanic、`BAD_ALLOC`、`BAD_SURFACE`、overlay render/import failureは
ありません。

### Build warning出所 (2026-11-23)

実機debug buildログのRust warning summaryはdefaultで5件、DRMで7件で、**すべて
同梱`third_party/smithay` 0.7.0由来**です。内訳はunused importとfunction itemの
integer castです。DRM buildにはこれに加え、SmithayのGBM testで
`_FORTIFY_SOURCE`のC warningも出ます。Nexus自身の`src/`由来warningではなく、
default/DRM双方の`cargo clippy --all-targets --locked -- -D warnings`は成功して
います。warningはtest failureではなくvendored dependencyの既知警告として記録します。

### 実機反映・build確認 (2026-11-23, expanded F2)

- local git bundleでexpanded F2 implementationを含む確定commit `25f8f97`を
  実機 `/home/luke/Compositor` の`deployed` branchへ反映し、tracked差分を
  更新しました。同期後のHEADは`25f8f97`です。
- ユーザー所有の未追跡 `docs/atlas/README.md`, `scripts/dpms-test.sh`,
  `scripts/partial-test.sh` は削除せず、同期前後でSHA-256が一致することを
  確認済みです。
- 実機側でdefault debug build (`cargo build --locked`) とDRM debug build
  (`cargo build --locked --features drm`) が成功しました。
- 実機側でheadless smoke **5 passed / 0 failed** を確認しました。
- 上記は反映・build・smokeの確認であり、実画面の座標、session-lockの
  vblank/page-flip、pointer motion、output-management実monitor操作は下の
  ユーザー実施チェックと分離しています。

### 実DRM overlay/protocol/capture確認 (2026-11-23)

- 確認時の`deployed` HEADは`9c904a6`。`eDP-1`と`HDMI-A-1`はいずれも
  `connected`で、`/api/outputs`は両出力1920x1080 (eDP-1: x=0,
  HDMI-A-1: x=1920) でした。
- `/api/debug`の出力別overlayは2件で、hashは
  `18105982296212455441` (eDP-1) と `12653008015231263838`
  (HDMI-A-1) が相違し、どちらも`tex=true`でした。静止sceneの2秒観測では
  `overlay_renders`は変化せず、loop進行を示す`frames_skipped`だけ増加しました。
- 実DRM compositorへのprotocol clientで、roleを持つsurfaceへの
  `get_xdg_surface`が`xdg_wm_base.error.role` (code 0)、同一
  `xdg_surface`のlive role二重生成が
  `xdg_surface.error.already_constructed` (code 2) になり、旧role object
  破棄後の同一role再生成も成功しました。
- eDP-1のoverlayだけを差し替えると変更側hashだけが変わり、HDMI-A-1の
  captureは変更前のPNGとbyte-for-byte一致しました。
- eDP-1の専用overlayを空HTMLで解除すると、内蔵既定fallbackのhash
  `9853336201781426511`へ切り替わりました。元の専用HTMLを再設定すると
  `18105982296212455441`へ戻り、captureも変更前baselineと完全一致しました。
- 最終`grim -o` captureは両出力とも1920x1080で、eDP-1は
  `ac3c9af0278b1ba15ad7625da8bfc7e33f1c4e617391074d19f9ba880779442a`、
  HDMI-A-1は
  `8d997ae92bcf4f89f731af37af87c17104e833a529e05f9c0a99d2ab99c1c64a`。
  両画像は相違し、各connectorに`DISPLAY 1` / `DISPLAY 2`が表示されました。
- 上記は出力別overlay、exact XDG role error、実captureの遠隔確認です。
  output-management lifecycleとsession-lockのprotocol/present/screencopyは下記の
  専用確認へ記録済みです。実画面のlock content視認、pointer motion、
  page-flip/vblankはユーザー実操作でPASSを確認済みです。F1/F3の実absolute入力、
  F2のpopup親子menuとF4のclick grab + client DnD併用は残課題です。

### 実機反映・build確認 (2026-11-22, F1〜initial F2/F4)

- local git bundleで確定commit `1e23d7f`を実機 `/home/luke/Compositor` の
  `deployed` branchへ反映し、tracked差分を更新しました。同期後のHEADは
  `1e23d7f`です。この記録はF1/F3、initial F2、F4までの反映であり、上の
  expanded F2 implementationは含みません。
- ユーザー所有の未追跡 `docs/atlas/README.md`, `scripts/dpms-test.sh`,
  `scripts/partial-test.sh` は削除せず、同期前後でSHA-256が一致することを
  確認済みです。
- 実機側でdebug DRM build (`cargo build --locked --features drm`) が成功しました。
- 実機側でdebug protocol clientのbuild
  (`cargo build --locked --examples`) が成功しました。
- 実機側でheadless smoke **5 passed / 0 failed** を確認しました。
- `eDP-1`と`HDMI-A-1`はいずれも`connected`でした。
- 上記は反映・build・smokeの確認であり、実画面の座標、session-lockの
  vblank/page-flip、pointer motion、output-management実monitor操作は下の
  ユーザー実施チェックと分離しています。

## 実測結果 (2026-11-19)

実機: nixos-btw / i915 / eDP-1 (ノートPC) + HDMI-A-1 (外付け) とも
1920x1080@60。SSH 経由の seat-less 直接 open (`NEXUS_DRM_NO_SEAT=1`) で実行。

| 項目 | scale=1.0 | scale=1.5 |
|---|---|---|
| `/api/outputs` | 2件 (0,0) / (1920,0)、各 1920x1080 | 2件 (0,0) / (1280,0)、各 1280x720 (論理) |
| `/api/debug` overlays | 2件・hash 相違・tex=true | 2件・hash 相違・tex=true |
| `/api/overlay-for` 差し替え | 片方のみ hash 変化・解除は共通/内蔵既定へfallback | 同左 |
| `grim -o` PNG 寸法 | 1920x1080 | 1920x1080 (物理px) |
| 実画面 | DISPLAY 1 / DISPLAY 2 が中央 | 同左 (1.5倍サイズ) |
| `overlay_renders` | 静止HTMLで増殖なし | 静止HTMLで増殖なし |
| CPU | idle で高値にならない | idle で高値にならない |

- scale=1.5 の検証中に発見・修正した不具合は `8988d89` を参照
  (DRM シーン要素の scale 倍拡大 / screencopy のサイズ告知 2倍)。
- 確認中は `NEXUS_DPMS_TIMEOUT=0` を付ける (無入力 5分で画面消灯するため)。
- bridge トークンは **Compositor 再起動ごとに再生成**される。
  `cat "$XDG_RUNTIME_DIR/nexus-bridge-token"` は必ず
  **起動後** に実行する (起動前に読むと `{"ok":false,"error":"forbidden"}`)。

## 実測結果 (2026-12-01, dest-relative damage / layer DOM / SIGTERM)

実機: nixos-btw / i915 / eDP-1 (ノートPC) + HDMI-A-1 (外付け) とも
1920x1080@60。`deployed` = `7629d2d` (release build, `--features drm`)。
SSH 経由の seat-less 直接 open (`NEXUS_DRM_NO_SEAT=1`) で実行。

計測スクリプトは `scripts/device-verify/` に収録済み (実機 `/tmp/` にも
配置)。すべて read-only で、compositor の状態を変更しない。

| 計測 | 結果 |
|---|---|
| **点滅 (clear色パッチ)** | busy client 窓 `(1304,120)-(1800,960)` を 24フレーム: **clear ピクセル modal=0 / max=0 / total=0**、上端32px strip も **0/24 フレームで clear ピクセル無し** → **点滅なし** |
| **部分damageの発生** | 連続 23 フレームペアすべて发生变化 (diff 271〜467px)、差分 bbox = `(1346,123)-(1412,130)` = **busy client の時刻テキスト領域だけ** → 部分更新が起きており、その領域だけが正しく再描画されている |
| **ring 幾何 (隙間)** | win1 (foot, inactive blue) ring = `x=112..119` / 窓左縁 `120`、win2 (kitty) ring = `x=704..711` / 窓左縁 `712` → **隙間 0** (ring が窓に密着) |
| **ring 幾何 (重なり)** | ring 外端 `624` → `704` の間に **80px の背景帯** → **重なりなし** |
| **layer DOM (global)** | `layer:"bar"` へ `setText` → **eDP / HDMI 両方**に `#deco-state` (色 `#9fe8c0`) が 126px / bbox `(1805,14)-(1903,24)` で一致 |
| **layer DOM (出力指定)** | `output:"nexus-drm-EmbeddedDisplayPort-1"` → **eDP のみ** 95px / bbox `(1841,14)-(1903,24)` に変化、**HDMI は 126px / `(1805,...)` のまま** (変化なし) |
| **layer DOM (復元)** | `deco clicks: 0` へ戻す → 両出力 97px / `(1821,...)` で一致 (復元成功) |
| **装飾 DOM (窓2)** | `decoration:2` へ `setText` → 窓2 の tag 領域 `(696,94)-(816,114)` が **328px 変化** (bbox `(696,97)-(747,108)`) |
| **装飾 DOM (窓1→窓2 独立)** | 窓2 だけ差し替えたとき窓1 の tag 領域 `(104,94)-(224,114)` は **0px 変化** |
| **装飾 DOM (窓2→窓1 独立)** | 窓1 だけ差し替えたとき窓2 の tag 領域は **0px 変化**、窓1 の tag 領域は **335px 変化** → **双方向に独立** |
| **装飾 DOM (復元)** | 復元後は元と **0px 差分** (完全一致) |
| **装飾 viewport** | 3窓とも `viewport=560x904` (496+64 / 840+64)、`decorations[]` に `{"window":1|2|3,"inset":32,"input":true}` |
| **layer scene 配置** | `bar` z=10 size=40 (top) / `veil` z=0 size=40 (left) / `dock` z=5 size=48 (bottom, HDMIのみ) |
| **通常フレームの damage** | `/api/stats/frame` → `damage_full=false`, `damage_rects=2` (= **partial damage**) |
| **SIGTERM 停止時間** | `bash scripts/device-verify/sigterm-measure.sh` → **567ms で graceful 終了**、ログに `Nexus Compositor (DRM) 終了`。watchdog (猶予10秒) は正常系では発火せず (保険として存在) |
| **ログ健全性** | `permission denied` / `panic` / `fatal` / `BAD_SURFACE` いずれも **0件** |

実測で判明した点:

- **装飾の重なりは意図外**。gap 96 > inset*2 = 64 のため理論上は重ならないが、
  実測でも ring 外端どうしに 80px の背景帯があり、重なりは起きていない。
- **ring と窓の隙間はない**。`.frame{inset:24px}` (inset 32 − border 8) で
  窓の縁に密着している。
- **ring の focus 色には遷移アニメーションがある**。DOM 反映の差分を測る
  ときは「2枚連続が一致するまで」待つ必要がある (色遷移を差分と誤判定する)。
- **screencopy では点滅の差分を原理的に検出できない**。`grim` は
  `needs_capture=true` → `damage=vec![full]` (全画面damage) を強制するため、
  出力絶対damageと dest-relative damage が同一の描画結果になる。実判定は
  部分damage中の目視であり、上記の clear ピクセル計測は補助である。

残作業は **利用者の実操作** (物理ポインタ / 物理ケーブル):

- BAR / VEIL / DOCK の位置と z-order の目視
- 部分damage中に 10秒見つめて明滅しないことの目視
- HDMI 抜挿 → DOCK/BAR の消滅と復帰、`layerSources.perOutput` の保持
- E-2 (画像/SVG アセット) / E-4 (timeline) / reduceMotion

> **更新 (2026-12-02)**: 上記のうち「装飾 BTN クリック」「`input:false` で
> 増えない / 窓がblurされる」「BAR BTN のアクセント反転」「hover で ring が緑」
> は **合成入力 (`POST /api/input`) で自動判定できる**  anymore
> (`scripts/device-verify/click-check.sh`)。残るのは目視・物理ケーブルの項目のみ。
> 詳細は下の「実測結果 (2026-12-02, 合成入力によるクリック/hover 判定)」。

## 実測結果 (2026-12-02, 合成入力によるクリック/hover 判定)

実機: nixos-btw / i915 / eDP-1 + HDMI-A-1 とも 1920x1080@60。
`deployed` = `8ebfdab` (release build, `--features drm`)。
物理ポインタを **一切使わず**、合成入力 (`POST /api/input`) のみで判定した。

`scripts/device-verify/click-check.sh` の6判定:

| # | 判定 | 結果 |
|---|---|---|
| 1 | 装飾 BTN クリック → `deco clicks` が増える (`input:true`) | PASS (0 → 1) |
| 2 | `input:false` では増えない | PASS (1 → 1) |
| 3 | 装飾 BTN をクリックしても窓が blur されない (`activeWindow` 不変) | PASS (window 1 のまま) |
| 4 | `input:false` だと background click として窓が blur する | PASS (`activeWindow` → 0) |
| 5 | BAR BTN クリック → アクセント色が反転する (layer scene) | PASS (`true` → `false`, x=370) |
| 6 | hover で ring が緑 `#4ad07a` になる | PASS (リングピクセル (74,208,122)) |

補足の事実:

- `forward` は「protocol client へも流すか」だけを制御する。compositor 内部の
  hover 状態 (装飾色・`hovered` フラグ) は **forward 無しでも** 実入力と同じ
  条件で更新される。
- `hovered` は `Nexus.windows()` / `GET /api/windows` から観測できる
  (装飾 hook が受け取る `hovered` と同じ状態)。
- BAR BTN の位置は `hit_json` が要素単位の hit を公開しないため、
  ボタン背景色 `#23384f` の **複数行** 走査で検出する (テキスト行では背景が
  文字で途切れる)。検出失敗時は粗探索にフォールバックする。

### 再現手順

```bash
# 実機へ配置して実行
scp -r scripts/device-verify luke@192.168.3.3:/tmp/

ssh luke@192.168.3.3 'bash -s' <<'EOF'
export NEXUS_TOKEN=nexus-ime-test-87efd17
export NEXUS_BASE=http://127.0.0.1:3940
export XDG_RUNTIME_DIR=/run/user/1000
export WAYLAND_DISPLAY=wayland-nexus-0
bash /tmp/device-verify/flicker-check.sh /tmp/opencode/flicker-run 24
bash /tmp/device-verify/ring-geometry.sh /tmp/opencode/ring-geo
bash /tmp/device-verify/layer-dom-check.sh
bash /tmp/device-verify/deco-dom-check.sh
bash /tmp/device-verify/click-check.sh
EOF
```
