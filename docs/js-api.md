# Nexus JS API Reference

compositor設定ファイル (`$NEXUS_CONFIG` > `./nexus.js` > `~/.config/nexus/compositor.js`。
`NEXUS_CONFIG` 明示時はフォールバックしない)
から使えるAPI。

設計原則:
- 操作系はすべて非同期 (Promise)。スナップショット参照系 (`windows()` /
  `output()`) は同期で直近値を返す (stale-while-revalidate)
- `on()` は解除関数を返す
- 購読は差分のみ。初期状態は `windows()` 等で取得する
  (取得と購読の間のレースを防ぐ)

## 0. コア / メタ情報

```js
await Nexus.version();       // { api: "1", compositor: "0.1.0" }
await Nexus.capabilities();  // ["windows","spawn","layout",...] 使える機能一覧
await Nexus.ready();         // ブリッジ接続完了 (compositor内では即時)
Nexus.log(level, ...args);   // Rust側ログに流す (level: error/warn/info/debug)
Nexus.env("NAME");           // 環境変数を読む (未設定は null)。設定の挙動切替用
Nexus.reducedMotion();       // true ならアニメ/トランジションを抑制 (NEXUS_REDUCE_MOTION=1)
```

`Nexus.log` は第1引数が level なら残りを連結してそのレベルで出力する。
level が `error`/`warn`/`info`/`debug` のいずれでもない場合は
第1引数をメッセージ本文として `info` レベルで出力する。

## 1. ウィンドウ

```js
Nexus.windows();             // [{id,x,y,w,h,active,title,appId,pid,cmd,maximized,fullscreen,hidden,hiddenBy?,output,minimized,alwaysOnTop,workspace,floating}] (同期)
Nexus.output();              // {w,h,usable:{x,y,w,h}} (主出力。同期)
Nexus.outputs();             // [{name,x,y,w,h,active,scale,usableX,usableY,usableW,usableH,sceneId}] (同期)
Nexus.modifiers();           // {ctrl,alt,shift,logo,caps,num,altgr} (同期)
await Nexus.focus(id);       // 除外中(hidden)の窓は復帰させて当てる
await Nexus.closeActive();
await Nexus.close(id);       // 指定IDの窓へcloseを要求 (クライアント拒否可)
await Nexus.setWindowFlags(id, { floating: {x,y,w,h} }); // ネイティブWM指定
await Nexus.setWindowRules([{ appId: "pavucontrol", floating: true }]); // 宣言的ルール
await Nexus.setWorkspace(0); // 表示するワークスペース
Nexus.on("window-opened", e => {});   // {id,title,appId,pid,cmd}
Nexus.on("window-updated", e => {});  // {id,title,appId,maximized,fullscreen}
Nexus.on("window-closed", e => {});   // {id}
```

`title`/`appId` はxdg-shell由来、`pid` はWayland credentials、
`cmd` は `/proc/pid/exe` のbasename (取得失敗時は空)。

## 3. アプリ一覧・起動

```js
await Nexus.apps.list();       // [{id,name,exec,icon,categories}]
await Nexus.apps.search("term");
await Nexus.apps.categories(); // カテゴリ一覧 (クライアント側で導出)
await Nexus.apps.launch("foot"); // true=受付 (起動成否はwindows購読で確認)
```

`.desktop` (`XDG_DATA_DIRS` + `~/.local/share/applications`) を走査。
`NoDisplay`/`Hidden`/非Applicationは除外。`Exec` の `%f` 等は除去済み。
`launch` はシェルを経由せずargv起動する。お気に入り・履歴・
アイコンdataURL・mime・インストール通知は将来拡張。

## 14. システム状態 (一部)

```js
await Nexus.stats.cpu();     // {usage, total, idle} (/proc/stat差分。初回は0)
await Nexus.stats.memory();  // {totalKb, availKb}
await Nexus.stats.battery(); // {present, capacity, status, ac} (/sys/class/power_supply)
await Nexus.stats.network(); // {wifi, connected, interface, signal, wired, online}
                             // Wi-Fiはインターフェース/接続/電波強度のみ (SSIDは取得しない)
```

## 17. テーマ

```js
await Nexus.theme.get();      // {global:{...}, perOutput:{...}}
Nexus.theme.set(patch);       // 共有テーマへ差分適用
Nexus.theme.setFor(output, patch); // 出力別テーマへ差分適用
Nexus.theme.on("changed", cb);// テーマ変更通知 (Nexus.on("theme-changed") と同じ)
```

正本は **Rust 側の `ThemeState`** で、JS/HTTP は patch を要求してメインループが
適用する (他 API と同じ non-blocking 契約)。実検出 (gsettings等) は未実装。

- `global` は全出力共通、`perOutput` は出力名ごとの上書きpatch。
  出力別patchは **global への相対差分** として保存されるため、global を
  変えても出力別の上書きはそのまま追従する。
- patch の項目は「未指定なら現状維持」。**1項目でも不正なら patch 全体を
  拒否** してテーマは前の状態のままになる (atomic)。不正な値
  (CSS injection Attempt等) の例は `accent: "red;} body{display:none}"`。
- 変更すると対象出力のscene document が作り直され、**CSS custom property**
  (`--nexus-*`) として反映される。設定リロード (config再読込) では
  破棄されない。
- `Nexus.theme.setFor(output, {})` はその出力のpatchを削除し global へ戻す。
- 通知イベント: `{type:"theme-changed", scope:"global"|<出力名>, theme:{global,perOutput}}`。

詳細は [`Nexus.setTheme(patch) / Nexus.setThemeFor(outputName, patch)`](#nexussetthemepatch--nexussetthemeforoutputname-patch) 節。

## 18. 通知 / OSD

```js
await Nexus.notify(spec);        // 通知を1件表示する
await Nexus.dismissNotification(id); // 通知を消す
await Nexus.notifications();     // {items:[...], count, maxVisiblePerOutput}
await Nexus.notificationZone();  // 通知が出る場所 (出力ごとの矩形)
```

正本は **Rust 側の `NotificationState`**。JS/HTTP は追加・消去を要求して
メインループが適用する (他 API と同じ non-blocking 契約)。

### spec のフィールド

| フィールド | 型 | 既定 | 説明 |
|---|---|---|---|
| `title` | string | - | 既定 toast の表題 (プレーンテキスト) |
| `body` | string | - | 既定 toast の本文 (プレーンテキスト) |
| `html` | string | - | 生 HTML (`title`/`body` より優先) |
| `output` | string | アクティブ出力 | 表示する出力名 (**追加した時点** で固定) |
| `priority` | number | `0` | 大きいほど前面。表示順は priority → 作成順 (古いほど前面) |
| `ttlMs` (別名 `ttl`) | number | `0` | 表示時間 (ms)。`0` は自動消滅しない。上限10分 |
| `width` | number | `360` | 幅 (logical px) |
| `height` | number | `64` | 高さ (logical px) |

- `output` を省略した通知は、**追加した時点** のアクティブ出力へ固定される。
  ポインタを別画面へ動かしても通知が画面間を移動することはない。
- `title`/`body` のどちらか (または `html`) が無いと **拒否** される。
- `title`/`body` は **プレーンテキスト** として扱い、既定 toast の HTML に
  埋め込むときにエスケープする (`<` → `&#60;` など)。通知内容経由の
  markup injection は起こらない。
- 既定 toast はテーマ (E-3) の custom property を使う
  (`var(--nexus-panel)` / `var(--nexus-accent)` / `var(--nexus-text)` / ...)。

### 決まった振舞い

- 通知1件 = 出力ごとに **1つの scene** (`SceneSlot::Notification(id)`)。
  scene は出力ごとに独立した document を持つので、per-output テーマもそのまま
  解決される。出力未指定の通知は **追加した時点** のアクティブ出力へ固定され、
  ポインタ移動で画面間を移動することはない。
- 同じ出力には同時に **3件** (`MAX_VISIBLE_PER_OUTPUT`) まで表示し、残りは
  **queue** で待つ。前面の通知が dismiss / TTL切れになると queue の通知が
  昇格する。
- 通知は出力の **右下** に段積みする (下段から上へ)。`margin` 16px、
  `gap` 8px。
- **通知ゾーン表示**: 通知 toast と同じ場所 (右下 360x64, margin 16) に、
  通知が無い出力でもテーマの accent 色で **控えめな角丸枠 (1px, 低アルファ)**
  を常設する。通知が出ているときは toast が枠の上に重なる。
  `Nexus.configure({notifications:{zoneHint:false}})` で OFF にできる。
- 通知は **overlay より前面** に描画する (OSD として常に手前に出す)。
- 通知 scene は **入力を受け付けない** (`accepts_input=false`)。背景を奪わず、
  dismiss は API からのみ。
- compositor 全体で保持する通知は **32件** まで。上限を超えた場合は
  「優先度が最も低く、かつ最も古い」ものを捨てる (`notification-dismissed`
  イベント reason=`dropped`)。
- TTL切れ / dismiss / 上限超過で state から消え、scene も破棄される。

### 通知イベント

```js
Nexus.on("notification-added", (e) => {
  // {type:"notification-added", id, output, priority}
});
Nexus.on("notification-dismissed", (e) => {
  // {type:"notification-dismissed", id, reason:"dismissed"|"expired"|"dropped"}
});
```

### HTTP

| メソッド | パス | body | 返り値 |
|---|---|---|---|
| `POST` | `/api/notify` | spec (オブジェクト) | `{"ok":true}` |
| `POST` | `/api/notify/dismiss` | `{"id":"..."}` | `{"ok":true}` |
| `GET` | `/api/notifications` | - | `{items:[...], count, maxVisiblePerOutput}` |
| `GET` | `/api/notification-zone` | - | `{outputs:[{output,x,y,w,h}], width, height, margin, hint}` |

`GET /api/state` の `notifications` にも同じ件数と要約が出る。
`notificationZone` にも通知ゾーンの矩形 (出力ごと) が出る。
`uiScenes` の各要素には `notification` (通知 id) が付く。

### 通知ゾーン (通知が出る場所)

```js
const zone = Nexus.notificationZone();
// {outputs:[{output:"eDP-1", x:1544, y:1000, w:360, h:64}], width:360, height:64, margin:16, hint:true}
```

- `x/y/w/h` は **出力 local の logical px**。通知 toast (既定 360x64) が
  現れる位置そのもの。
- `hint` は通知ゾーン表示 (控えめな枠) が有効かどうか。
  `Nexus.configure({notifications:{zoneHint:false}})` で変更できる。

起動時に `src/boot.js` が `globalThis.Nexus` を定義し、次に設定ファイルを実行する。
設定ファイルは `Nexus.on(...)` 購読・`__nexus_on_layout` 定義・各種設定呼び出しを行う場所。

## Nexus.spawn(cmd) -> Promise<bool>

クライアントを起動する (`WAYLAND_DISPLAY` 付きでfork)。受付のみ返す。

```js
await Nexus.spawn("foot");
```

## Nexus.windows() -> [{id,x,y,w,h,active,hovered,title,appId,pid,cmd,x11,maximized,fullscreen,hidden,hiddenBy?,output,minimized,alwaysOnTop,workspace,floating}]

`hovered` はポインタがその窓上にあるか (装飾 scene の hover 連動と同じ状態)。
`__nexus_on_decoration` に渡す窓JSONの `hovered` と一致する。

直近スナップショットの配列。`x/y/w/h` は論理座標・サイズ。
`title`/`appId` はxdg-shell (X11窓は `_NET_WM_NAME`/WM_CLASS) 由来 (未設定時は空文字)。
`x11` はXWayland経由のX11窓かどうか。
`pid` はクライアントのプロセスID (取得失敗時0)、
`cmd` は `/proc/pid/exe` の basename (失敗時空文字)。
`maximized`/`fullscreen` はクライアント要求状態、`hidden` は除外中、
`hiddenBy` は除外理由 (`js`=レイアウトのhidden指定 / `wm`=最小化・別ワークスペース。
表示中は省略)、`output` は所属出力名 (単一時は主出力名)。
`minimized`/`alwaysOnTop`/`workspace`/`floating` は
`Nexus.setWindowFlags()` のネイティブ状態 (`workspace`/`floating` は未指定時null)。

## Nexus.output() -> {w,h,usable}

フォーカス出力 (ポインタ直下 > アクティブ窓 > 先頭) の論理サイズ。
`usable` は排他ゾーン (layer-shell のバー/パネル) を除いた利用可能領域
`{x,y,w,h}`。JSレイアウトは通常こちらを基準にする。
バーが無ければ `usable` は `{0,0,w,h}` と一致する。

## Nexus.outputs() -> [{name,x,y,w,h,active,scale,usableX,usableY,usableW,usableH,sceneId}]

出力一覧。`active` は現在フォーカスされている出力 (ポインタ直下 >
アクティブ窓 > 先頭)。`scale` は fractional scale (通常1.0)。
`usableX/Y/W/H` は各出力の利用可能領域。内蔵グリッド (`compute_rust_grid`) は
出力ごとに独立してこの領域を基準に配置する。

`sceneId` は内蔵HTML UIのscene instance ID (scene lifecycle ID)。起動時にlive出力へ正のunique IDを
割り当て、JavaScript設定の評価時から`Nexus.outputs()`へ公開します。各live出力は
独立したDOM document、hover、DOM focus、scroll、text input、texture/render
stateを持ちますが、keyboard/IME recipientはregistry全体で一つだけです。

出力名ではなく接続した`Output`の同一性でsceneを区別するため、同名出力が複数
存在してもIDは異なります。unplugでsceneを破棄し、replugすると同じ出力名でも
新しい`sceneId`になります。resizeはoutput identityを変えないため同じIDを
保持しますが、viewport変更でdocumentが差し替わりscene-local DOM stateは
破棄されます。そのsceneがglobal focus所持中ならglobal focus/IMEも解除されます。

## Nexus.modifiers() -> {ctrl,alt,shift,logo,caps,num,altgr}

現在の修飾キー/ロック状態 (同期スナップショット)。`caps`/`num` はトグル状態、
`altgr` は ISO level3 shift。入力のたびに更新される。ステータス表示用。

## Nexus.close(id?) / Nexus.closeActive() / Nexus.focus(id) -> Promise<bool>

`close(id)` は指定IDの窓へcloseを要求する。id省略時は `closeActive()` と同じ。
`closeActive()` は操作対象ウィンドウを閉じる。xdg-shellの仕様上、クライアントが
拒否した場合は閉じない。`focus(id)` は ID指定でフォーカス
(activate+raise+キーボードフォーカス)。いずれも受付のみ返し、対象不在時は無視される。
適用完了は `/api/state` の `appliedSeq` が増えたことで判定できる。

clientがtoplevel roleを破棄してclosing fadeへ入ると、compositorは破棄時の
geometry・output・stack slotを保持し、元のz-orderを維持します。dead roleへの
activationでclosing windowをfocus/activeへ戻すこともありません。ただしfade
contentはunderlying `wl_surface`から取得するため、clientがsurfaceも破棄した
場合は描画できなくなります。

## Nexus.blur() -> Promise<bool>

全ウィンドウを非アクティブ化してキーボードフォーカスを外す。
空きタイル選択時など、フォーカスを明示的に外したい時に使う。

## Nexus.on(type, cb) -> unsubscribe

イベント購読。戻り値の関数で購読解除する。`type` 一覧:

| type | payload | 発火条件 |
|---|---|---|
| `window-opened` | `{id,title,appId,pid,cmd}` | toplevel生成時 (title等は空の場合あり) |
| `window-updated` | `{id,title,appId}` | title/app_id確定・変更時 |
| `window-closed` | `{id}` | toplevel破棄時 |
| `window-drag-drop` | `{id,x,y}` | Ctrl+Alt+左ドラッグ終了時 (グローバル論理座標。最寄りセルへスナップする用途) |
| `key` | `{name}` | キーバインド `emit:<name>` 発火時 |
| `mark` | `{name}` | Marksホットスポット押下時 |
| `window-focused` | `{id}` | キーボードフォーカス変更時 |
| `timeline-done` | `{id}` | `Nexus.timeline()` のtimelineが完了したとき |
| `bridge-ready` | `{}` | HTTPブリッジ初回スナップショット到着時 (ブラウザ用) |

ハンドラ例外はログ化して継続する。

## Nexus.log(msg) / console.log / console.error

compositorのログに出力する (`[js]` 付き)。

## Nexus.sleep(ms) -> Promise

非同期タイマ。`await Nexus.sleep(100)` の形で使う。
compositorは2ms予算でイベントループを駆動するため、compositorを止めない。

## Nexus.setInterval(fn, ms) -> () => void

`fn` を約 `ms` ミリ秒ごとに実行する。戻り値は停止関数。
設定リロード時には登録済みの全タイマが**自動停止**されるため、旧設定の
ループが残り続けることはない (`for(;;){await Nexus.sleep(...)}` を手書きしない)。

```js
Nexus.setInterval(() => updateOverlay(), 20000);
const stop = Nexus.setInterval(tick, 1000);
stop(); // 個別停止
```

## Nexus.onFrame(cb) -> unsubscribe

`cb(now)` を毎フレーム (出力リフレッシュ間隔) 呼ぶ。`now` はプロセス起動からの
単調ミリ秒。1件でも登録されている間はCompositorが**連続描画**する。戻り値で解除。
設定リロード時は自動解除される。

```js
const off = Nexus.onFrame((now) => {
  Nexus.setOverlay(render(now));
});
off();
```

## Nexus.ease(name | fn) -> (t) => t

イージング関数を返す。名前: `linear` / `in` / `out` / `inOut` /
`easeIn` / `easeOut` / `easeInOut` / `quad*` / `cubic*` / `sine*` /
`backIn` / `backOut`。関数を渡した場合はそのまま返す。

## Nexus.tween(from, to, ms, opts?) -> Promise<number>

`from`→`to` を `ms` かけて補間し、最終値を resolve する。`opts`:
`{ easing, onUpdate(v, t, dt), onComplete(v) }`。`onFrame` を使うため
Compositorは補間中だけ連続描画する。

```js
Nexus.tween(0, 1, 300, {
  easing: "cubicOut",
  onUpdate: (v) => Nexus.setOverlay(card(v)),
});
```

`reduceMotion` が有効な場合は補間せず最終値を即時適用して resolve する。

## アニメーション timeline

`Nexus.timeline(spec)` は **Rust側** で補間する宣言型アニメーション。
時刻の解決・easing・frame budget・動的品質はすべてCompositor側で行うため、
JSの `setInterval` や `onFrame` に依存しない。

```js
await Nexus.timeline({
  id: "intro",                    // 省略時は `timeline-N` を自動採番
  tracks: [
    // overlay scene (既定の出力)
    { selector: "#card", prop: "opacity", from: 0, to: 1, duration: 300 },
    // 出力固有の overlay scene
    { output: "HDMI-1", selector: "#card", prop: "opacity", from: 0, to: 1, duration: 300 },
    // layer scene
    { output: "HDMI-1", layer: "dock", selector: "#icon", prop: "opacity", from: 0, to: 1, duration: 300 },
    // 窓装飾 scene (window id)。output を省略すると窓の出力が使われる。
    { decoration: 3, selector: ".frame", prop: "opacity", from: 0, to: 1, duration: 300 },
  ],
});
```

### spec のフィールド

| フィールド | 型 | 既定 | 説明 |
| --- | --- | --- | --- |
| `id` | string | `timeline-N` | timeline の識別子。同IDの再登録は前を置き換える |
| `tracks` | array | `[]` | 1つのpropertyを動かすトラックの配列 |

### track のフィールド

| フィールド | 型 | 既定 | 説明 |
| --- | --- | --- | --- |
| `output` | string? | focused scene → active output | 対象出力名 |
| `layer` | string? | `null` (overlay scene) | 対象layer ID (`Nexus.setLayer` の id) |
| `tile` | string? | `null` | 対象タイル ID (`Nexus.setTile` の id, E-1c) |
| `decoration` | number? | `null` | 対象窓装飾の window ID (`__nexus_on_decoration` の窓) |
| `selector` | string | 必須 | CSSセレクタ |
| `prop` | string | 必須 | CSS property 名 |
| `from` / `to` | number | `0` | 補間の始点・終点 |
| `unit` | string | `""` | 値の単位 (`px` / `%` / `deg` ...) |
| `duration` | number | `0` | 補間時間 (ms)。`durationMs` も可 |
| `delay` | number | `0` | 開始待ち (ms)。`delayMs` も可 |
| `easing` | string? | 全体の設定 (`cubic-out`) | トラック単位のeasing |

- `selector` か `prop` が無いトラックは丢弃される。
- 1つのtimelineは **overlay scene / layer scene / タイル scene / 窓装飾 scene / 異なる出力のscene** を横断できる。
- `output` を省略した track は、適用時の focused scene → active output の順で解決する。
  `decoration` を指定した track は、その窓が載っている出力へ適用する。
- `decoration` > `tile` > `layer` の順に優先される。

### 完了通知

- 完了時に `timeline-done` イベントが発火する (`{ type: "timeline-done", id }`)。
- `Nexus.timeline()` の Promise も timeline ID で解決する。

```js
Nexus.on("timeline-done", (e) => console.log("done", e.id));
```

### 中断

```js
Nexus.cancelTimeline("intro"); // 最終値は適用しない
```

中断したtimelineは `timeline-done` を発火せず、Promiseも解決しない。
統計の `cancelled` に数えられる。

### reduceMotion

`animations.reduceMotion` (または環境変数 `NEXUS_REDUCE_MOTION=1`) が有効な
場合は補間せず **最終値を即時適用** して完了扱いになる。環境変数は設定ファイル
より優先する。

### frame budget と動的品質

`animations.frameBudget` (1〜100ms、既定 8ms) は1フレームのアニメーション
更新予算。予算を超えた分の更新は **次回フレームへ回され**、統計の `overruns` /
`lastDeferred` として観測できる。アニメーション中は描画品質を落とし
(shadow を簡略化)、`quality` が `"reduced"` になる。

## Nexus.animationState() -> object

アニメーション設定と統計 (読み取り専用) を返す。

```js
{
  activeTimelines: 0,   // 実行中のtimeline数
  activeTracks: 0,      // 実行中のトラック数
  started: 0,           // 開始したtimeline数 (累積)
  completed: 0,         // 完了したtimeline数 (累積)
  cancelled: 0,         // 中断したtimeline数 (累積)
  budgetMs: 8,          // 1フレームの更新予算 (ms)
  lastFrameMs: 0.0,     // 直近フレームの更新所要時間 (ms)
  lastUpdates: 0,       // 直近フレームの更新件数
  lastDeferred: 0,      // 直近フレームで予算超過により回延期された件数
  overruns: 0,          // 予算超過フレーム数 (累積)
  lastOverrun: false,   // 直近フレームで予算超過したか
  quality: "full",      // "full" | "reduced"
  reduceMotion: false,  // reduceMotion が有効か
  easing: "cubic-out",  // 全体の既定easing
}
```

同じ内容は `/api/state` の `animation` と `/api/stats/frame` の `animation` にも
含まれる (デバッグ用・read-only)。

## Nexus.reducedMotion() -> boolean

`NEXUS_REDUCE_MOTION=1` が設定されているかを返す。設定ファイルの
`animations.reduceMotion` とは独立 (設定側の内容は `Nexus.animationState()`)。

## Nexus.configure(obj)

描画機能トグル。省略時は現状維持、未知キーは無視 (将来互換)。
ただし未知キー (タイポ) は **警告ログ** に出ます (HTTP 経路は 400)。

```js
Nexus.configure({ cursor: false });  // クライアントカーソル非描画
Nexus.configure({ overlay: false }); // HTMLオーバーレイ非描画
Nexus.configure({ animations: { duration: 220, easing: "cubic-out", fade: true, slide: true } });
Nexus.configure({ animations: { enabled: false } }); // アニメ無効化
Nexus.configure({ animations: { reduceMotion: true } }); // テーマ由来の非常停止
// 拡大縮小 (サイズ変化) 専用の時間・easing。enabled:false で即時切替
Nexus.configure({ animations: { zoom: { enabled: true, duration: 260, easing: "cubic-out" } } });
// カメラ移動時のタイル基盤 (marks) アニメ品質: "low" | "medium" | "high"
Nexus.configure({ animations: { marks: "high" } });
// 1フレームのアニメーション更新予算 (ms)。超過分は次回フレームへ回す
Nexus.configure({ animations: { frameBudget: 8 } });
Nexus.configure({ window: { margin: 8, titlebar: false } });
// 通知ゾーン (通知が出る場所) の控えめな枠を非表示にする
Nexus.configure({ notifications: { zoneHint: false } });
```

`overlay:false`はoverlayの描画だけを止めるのではありません。無効化境界で
全sceneのDOM focusを解除し、overlay IMEをdisableしてpending/queued
transactionを破棄し、scene-local animation bookkeepingを停止します。
overlay source/DOM自体は保持されますが、`overlay:true`へ戻してもfocusやIME
recipientは自動復元されません。再度クリックするか `Nexus.dom.focus()`で
明示的にfocusしてください。

## Nexus.configure({window})

窓装飾。余白はタイル内に収め、下のタイル基盤を見せる。名前欄は
コンポジタ描画の上部帯 (既定OFF)。領域確保はしないため画面端では
内容に被る場合がある。

| キー | 既定 | 説明 |
|---|---|---|
| `margin` | 0 | 窓周囲の余白px (上限128) |
| `titlebar` | false | 窓上部に名前欄を描く |

| キー | 既定 | 説明 |
|---|---|---|
| `cursor` | true | クライアントカーソル面を描画 |
| `overlay` | true | 内蔵HTMLオーバーレイを描画 |
| `animations.enabled` | true | ウィンドウのスライド+フェード |
| `animations.duration` | 220 | 期間ms (上限2000) |
| `animations.easing` | `cubic-out` | `linear`/`cubic-out`/`cubic-in-out` |
| `animations.fade` | true | 新規ウィンドウのフェードイン |
| `animations.slide` | true | 位置スライド |
| `animations.zoom.enabled` | true | サイズ変化 (ズーム/リサイズ) の補間 |
| `animations.zoom.duration` | 240 | ズームの期間ms (上限2000) |
| `animations.zoom.easing` | `cubic-out` | ズームのイージング |
| `animations.reduceMotion` | — | trueで全体無効 (設定時のみ) |
| `animations.marks` | `medium` | カメラ移動時のタイル基盤アニメ品質 `low`/`medium`/`high` |
| `effects.enabled` | true | エフェクト全体 |
| `effects.shadows` | true | 窓背後のドロップシャドウ |
| `effects.shadowColor` | `#000000` | シャドウ色 (`#rgb`/`#rrggbb`) |
| `effects.shadowOpacity` | 1.0 | シャドウ濃度 (0-1) |
| `effects.shadowBlur` | 24 | シャドウの広がりpx (0-64、0で無効) |
| `effects.shadowOffsetX/Y` | 0/6 | シャドウのずらしpx (±64) |
| `effects.dim` | true | 非アクティブ窓のディム |
| `effects.dimStrength` | 0.18 | ディム濃度 (上限0.6) |
| `effects.radius` | 12 | 角丸 (上限32) |
| `effects.borderWidth` | 2 | アクティブ窓の縁幅px (上限8、0で無効) |
| `effects.borderColor` | `#5b6cff` | 縁色 (`#rgb`/`#rrggbb`) |
| `notifications.zoneHint` | true | 通知ゾーン (通知が出る場所) の控えめな枠を常設表示 |

```js
// シャドウを青く大きく、選択窓の縁を太く赤く
Nexus.configure({ effects: {
  shadows: true, shadowColor: "#1a2aff", shadowOpacity: 0.7,
  shadowBlur: 32, shadowOffsetY: 8,
  borderWidth: 3, borderColor: "#ff5555",
} });
Nexus.configure({ effects: { enabled: false } });
Nexus.configure({ window: { margin: 8, titlebar: false } });
```

| キー | 既定 | 説明 |
|---|---|---|
| `window.margin` | 0 | 窓周囲の余白px (上限128。タイル基盤を見せる) |
| `window.titlebar` | false | 窓上部に名前欄を描く (高さ28px、領域確保なし) |

真の窓角丸クリップ・背景ブラーはカスタムシェーダが必要なため将来拡張。
シャドウは多層角丸テクスチャの重ね描画による簡易実装。

## Nexus.configure({keyboard})

キーボードのXKBレイアウトとリピート。省略キーは現状維持。XKB適用に
失敗した場合は直前の設定を維持する (壊れたキーマップへ切り替えない)。
起動時の既定は `NEXUS_XKB_*` / `NEXUS_KEY_REPEAT_*` 環境変数、未設定なら
xkbcommon の `XKB_DEFAULT_*` に委ねる。

```js
Nexus.configure({ keyboard: { layout: "jp", variant: "kana" } });
Nexus.configure({ keyboard: { layout: "us,ru", options: "grp:alt_shift_toggle" } });
Nexus.configure({ keyboard: { repeatDelay: 250, repeatRate: 30 } });
```

| キー | 既定 | 説明 |
|---|---|---|
| `rules` | 空 | XKBルール (`XKB_DEFAULT_RULES`) |
| `model` | 空 | XKBモデル (`XKB_DEFAULT_MODEL`) |
| `layout` | 空 | カンマ区切りのレイアウト (`XKB_DEFAULT_LAYOUT`) |
| `variant` | 空 | レイアウトごとのvariant (`XKB_DEFAULT_VARIANT`) |
| `options` | 空 | カンマ区切りのオプション (`XKB_DEFAULT_OPTIONS`) |
| `repeatDelay` | 200 | リピート開始までのms (1〜2000) |
| `repeatRate` | 25 | リピートHz (1〜200) |

## Nexus.configure({input})

libinputデバイス設定 (タッチパッド/マウス)。**DRMバックエンドでのみ反映**され、
ネスト (winit) では値の保持のみ。設定後のデバイス追加/変更にも自動適用される。
デバイスが項目をサポートしない場合はその項目だけ無視される。

```js
Nexus.configure({ input: {
  tapToClick: true, naturalScroll: true, accelSpeed: 0.2, accelProfile: "adaptive",
} });
Nexus.configure({ input: { leftHanded: true, middleEmulation: true } });
```

| キー | 説明 |
|---|---|
| `tapToClick` | タップでクリック |
| `tapDrag` | タップ&ドラッグ |
| `tapDragLock` | タップ&ドラッグのロック |
| `naturalScroll` | ナチュラルスクロール |
| `accelSpeed` | ポインタ加速量 (-1.0〜1.0、0が既定) |
| `accelProfile` | `"adaptive"` / `"flat"` |
| `leftHanded` | 左右ボタン入替 |
| `middleEmulation` | 中ボタンエミュレーション |

現在値は `GET /api/config` の `keyboard` / `inputDevices`、
適用レイアウトは `GET /api/state` の `keyboard` で確認できる。

## Nexus.relayout() -> Promise<bool>

レイアウト再計算を要求する。カメラ移動・割当変更など、JS側の状態変化を
配置に反映したいときに呼ぶ (次のフレームで `__nexus_on_layout` が走る)。

```js
Nexus.on("key", (e) => { /* cam更新 */ Nexus.relayout(); });
```

## Nexus.setMarks(marks, opts) -> Promise<bool>

画面注釈/ホットスポット表の登録。空配列で解除。

```js
await Nexus.setMarks([
  { x: 100, y: 200, w: 300, h: 200, border: "#00cc66", border_width: 3, name: "ws:0" },
  { x: 700, y: 390, w: 520, h: 100, name: "ws:0" }, // 縁なしホットスポット
]);
Nexus.on("mark", (e) => { /* e.name === "ws:0" */ });
```

| フィールド | 説明 |
|---|---|
| `x/y/w/h` | 論理px矩形 (w/hは10以上。上限64件、不正は捨てる)。`x/y`は負値/画面外も可 (退場アニメ用に保持される) |
| `border` | 縁色 (`#rgb`/`#rrggbb`。省略で縁なし) |
| `border_width` | 縁幅px (既定2、上限8) |
| `fill` | 塗り色 (`#rgb`/`#rrggbb`。タイル基盤等。省略で塗りなし) |
| `fill_alpha` | 塗り濃度 (既定0.25、上限1.0)。全窓の背後に描画 (窓を覆わない) |
| `radius` | 角丸半径px (上限64)。指定時は塗り・縁を窓と同じ角丸形状にする (省略で塗りは四角、縁は半径8) |
| `name` | クリック時に `mark` イベント (`{type:"mark", name}`) を配送。省略時は表示のみでクリック素通し |
| `passthrough` | `true` なら名前付きでもクリックを消費せずクライアントへ転送する。窓を覆う装飾マーク (Atlasのタイル枠等) 用 |

名前付き領域のクリックは、`passthrough: true` を除き、窓フォーカス・ポインタ転送を
行わず消費する (`mark` イベントを配送)。

`setMarks(marks, opts)`: `opts.camera` に前フレーム→今回のカメラ変換
(`{sx,sy,tx,ty,tw,th}`) を渡すと、名前付きMarksを全体的にまとめて補間する
(カメラ移動。位置・サイズとも `animations` の時間・easing)。
`opts.camera` を省略した場合は即時配置する (構造編集など)。
旧形式の配列のみの呼び出しも受け付ける。

品質は `Nexus.configure({animations:{marks}})` で切替:
- `low`: 補間しない (即時配置)
- `medium`: 目標サイズの角丸テクスチャを縮尺描画 (軽量。既定)
- `high`: サイズが変化する間だけ補間サイズの角丸を毎フレーム生成して等倍描画
  (滑らか・滲みなし。負荷高め)。大きなMarksは生成解像度を長辺512pxに抑え描画時に
  拡大する (毎フレーム生成のコスト抑制)。静止フレームは等倍キャッシュで描く。
  平行移動は`medium`と同じ等倍描画。

## Nexus.setInspect(bool) / インスペクタ HUD

テンプレート開発用の HUD（出力/ポインタ/窓一覧/marks/直近エラー）を表示切替します。
`NEXUS_INSPECT=1` で起動時から表示。キーバインドで切り替える場合は
`{ ..., action: "inspect" }` を使います。

```js
Nexus.setInspect(true); // HUD を出す (テンプレートの overlay より優先)
```

HUD はテンプレートの `Nexus.setOverlay` **の上に重ねて**表示します（置き換えません）。
テンプレート UI を見ながらデバッグできます（通常は切ったままに）。

## Nexus.saveState(obj) / Nexus.loadState() -> obj|null

テンプレート固有の状態 (ワークスペース/カメラ/独自設定など) を永続化します。
保存先は `$XDG_STATE_HOME/nexus/<template>.json` (無ければ
`~/.local/state/nexus/<template>.json`)。キーはアクティブなテンプレート名で、
`--config` で単一ファイルを指定した場合は `default` になります。
ただし `--config` のパスが `templates/<name>/config.js` の形なら
キー衝突を避けるため `<name>` を使います。

```js
const saved = Nexus.loadState();
if (saved) Object.assign(state, saved);
// 変更時に保存 (頻繁なら間引く)
Nexus.saveState({ workspaces, curWs, camera: { cx: cam.cx, cy: cam.cy, z: cam.z } });
```

- `saveState` は同期で `true`/`false` を返す (原子的に書き込み)。
- `loadState` は未保存/壊れている場合 `null` を返す。

## Nexus.configure({grid})

方眼グリッド表示 (Atlasのズーム・全体表示用)。

```js
Nexus.configure({ grid: { show: true, step: 240, color: "#ffffff", alpha: 0.08 } });
```

| キー | 既定 | 説明 |
|---|---|---|
| `show` | false | 表示ON/OFF |
| `step` | 0 | 間隔px旧式 (両軸に適用。20以上で有効) |
| `stepX`/`stepY` | 0 | 横/縦間隔px (矩形セル対応) |
| `color` | `#ffffff` | 線色 |
| `alpha` | 0.10 | 濃度 (上限0.5)。窓の上・オーバーレイの下に描画 |
| `fill` | — | 市松塗り色 (タイル識別用。省略で塗りなし) |
| `fillAlpha` | 0.12 | 塗り濃度 (上限0.5) |

## Nexus.setOverlayFor(outputName, html)

出力名ごとの専用オーバーレイ (マルチモニタ用)。指定した出力だけ別のHTMLを描きます。
それ以外の出力は既定の `Nexus.setOverlay` を使います。`html` を空文字にすると
その出力の専用オーバーレイを解除します。

```js
const outs = await Nexus.outputs();          // [{name,x,y,w,h,active,scale,sceneId,...}]
Nexus.setOverlayFor(outs[0].name, "<span>LEFT</span>");
Nexus.setOverlayFor(outs[1].name, "<span>RIGHT</span>");
```

- レイアウトも出力別にできます: `__nexus_on_layout(windows, output, outputs)` の
  `output` は対象出力、返す placement に `"output":"<name>"` を付けるとその出力へ
  配置されます (省略時はアクティブ出力)。詳細は下の `__nexus_on_layout` 節。
- 出力専用オーバーレイでも CSS の `transition`/`@keyframes` は有効です (Blitz側で再生)。
- **DOM/描画状態は出力ごとに独立**です (document/hover/focus/scroll/text input、
  テクスチャ/内容ハッシュ/アニメ判定をscene内で管理)。
  解像度やscaleが異なる出力が同時に動いていても、片方の更新で他方のHTMLが
  再描画されたり、アニメ判定が混ざったりしません。出力1つだけ差し替えた
  場合は、その出力だけが再描画されます。
- 出力ごとの現在状態は `GET /api/debug` の `overlays[]` で確認できます
  (`output`/`hash`/`tex`/`animating`/`frames`)。
- **出力のdetachで専用オーバーレイは消えません**。HDMI等の出力を抜いても
  source policyは保持され、同じ出力名へ replug すると専用オーバーレイが
  そのまま再適用されます (出力のscene/DOM/textureは破棄され、replug時は
  新しい `sceneId` のsceneが作られます)。未接続の出力名へ
  `Nexus.setOverlayFor` を呼んでおくこともできます。現在のsource policyは
  `GET /api/state` の `overlaySources.perOutput` で確認できます。

## Nexus.setLayer(id, spec) / Nexus.setLayerFor(outputName, id, spec)

出力に固定する **layer** (バー/パネル/ダッシュボード) を定義する。overlayと
同じBlitz (HTML/CSS) エンジンを使うが、出力全体ではなく出力の端に固定した
帯として描画される。overlayとは別のsceneなので、DOM/hover/focus/text input/
IMEはlayerごとに独立している (global keyboard focusはregistry全体で1つのまま)。

```js
// 全出力共通のlayer (上端バー)
Nexus.setLayer("bar", {
  html: '<button id="mute" data-nexus="mute">🔇</button>',
  anchor: "top",   // "top" | "bottom" | "left" | "right"
  size: 40,        // anchor方向の厚み (logical px)
  input: true,     // pointer/keyboard入力を受け取るか
  z: 0,            // z-order (大きいほど前面。同zならid順)
});

// 出力1専用のlayer (下端ドック)。専用定義はglobalを上書きする。
Nexus.setLayerFor("HDMI-1", "dock", {
  html: '<span>dock</span>',
  anchor: "bottom",
  size: 48,
  input: true,
  z: 5,
});

// 削除: global layerを削除 / 出力専用定義を削除 (globalへ戻る)
Nexus.setLayer("bar", null);
Nexus.setLayerFor("HDMI-1", "dock", null);
```

### spec のフィールド

| フィールド | 型 | 既定値 | 説明 |
|---|---|---|---|
| `html` | string | `""` | layerのHTML。空文字だと **その出力では描画しない** (無効化) |
| `anchor` | string | `"top"` | 固定辺 (`top`/`bottom`/`left`/`right`) |
| `size` | number | `32` | anchor方向の厚み (logical px)。上限 512 |
| `input` | boolean | `true` | `false` だと装飾だけ。配下のクリックを奪わない |
| `z` | number | `0` | z-order。大きいほど前面。同zならid順 |

- 戻り値は `Promise<boolean>` (要求を受け取ったこと。適用は次のフレーム)。
- layer数は出力ごとに上限16。厚みは logical px × 出力scale で物理pxになり、
  出力外へはみ出す分はclipされる。
- 座標系はoverlayと同じ **transform前のsource座標** (出力のmode物理サイズ基準)。
  pointerは global → output-local → inverse transform → scene-local の順で
  layerの局所座標へ変換される。
- **描画順**: `background → window → layer → overlay` (layerはoverlayより背面)。
  **入力順**: `overlay → layer (前面→背面)` の順で最初のinteractive要素が勝つ。
- **detachで消えません**。overlayのsource policyと同じく、出力を抜いても
  source policyは保持され、同じ出力名へ replug すると再適用される
  (scene/DOM/textureは破棄される)。現在のsource policyは
  `GET /api/state` の `layerSources` (`global`/`perOutput`/`outputs`) で確認できる。
- `GET /api/state` の `uiScenes[]` には overlay scene と layer scene が
  混在して並ぶ。`layer` フィールドが `null` なら overlay scene、
  文字列ならその layer の scene (`sceneId` も layer ごとに独立)。
  窓装飾 scene も同じ配列に混在し、`decoration` フィールドで区別する。
- 既存の **layer-shell protocol** (`zwlr_layer_shell_v1`) とは別物。
  layer-shellは外部clientのsurface、本APIは内蔵HTMLの帯。

## 19. Nexus.setTile(id, spec) / Nexus.setTileFor(outputName, id, spec)

出力内の **任意矩形** に置く HTML scene (カスタムタイル) を定義する。
layerは出力の端に固定する帯、窓装飾は窓に追従する frame だが、タイルは
**JS が矩形を指定する** ので、タイルWM (Atlas) のセルやダッシュボードの
ウィジェットなど、格子に紐付かない用途にも使える。

```js
// 全出力共通のタイル (出力local logical px の矩形)
Nexus.setTile("tile:0", {
  html: '<div class="badge">1</div>',
  rect: { x: 40, y: 50, w: 320, h: 180 },
  input: false,   // 既定 false。タイルは背景に徹して窓のクリックを奪わない
  z: 0,           // z-order (大きいほど前面。同zならid順)
});

// 出力1専用のタイル (専用定義はglobalを上書きする)
Nexus.setTileFor("HDMI-1", "tile:dock", {
  html: '<div class="badge">DOCK</div>',
  rect: { x: 1200, y: 700, w: 360, h: 200 },
  input: true,
  z: 5,
});

// 削除: global タイルを削除 / 出力専用定義を削除 (globalへ戻る)
Nexus.setTile("tile:0", null);
Nexus.setTileFor("HDMI-1", "tile:dock", null);
```

### spec のフィールド

| フィールド | 型 | 既定値 | 説明 |
|---|---|---|---|
| `html` | string | `""` | タイルのHTML。空文字だと **その出力では描画しない** (無効化) |
| `rect` | object | 必須 | `{x, y, w, h}`。出力local **logical px** (layerの厚み、装飾のinsetと同じ単位) |
| `input` | boolean | `false` | `false` だと描画だけ。配下のクリックを奪わない |
| `z` | number | `0` | z-order。大きいほど前面。同zならid順 |

- 戻り値は `Promise<boolean>` (要求を受け取ったこと。適用は次のフレーム)。
- タイル数は出力ごとに上限16。矩形の幅/高は上限 16384 logical px。
- `rect` の座標は **出力 local**。物理pxへの変換は出力scaleで行う
  (例: scale 1.5 なら 100 logical px = 150 物理px)。
- 出力から1画面以上外れたタイルは描かない (culling)。marksと同じ挙動。
- **描画順**: `background → tile → decoration → window → layer → overlay`。
  タイルは **窓より背面** なので、矩形の中に窓があると窓に隠れない余白部分
  だけがvisible。空タイルなら矩形全体がそのまま見える。
- **入力順**: `overlay → layer → tile → decoration` の順で最初のinteractive要素が
  勝つ。既定 `input:false` のタイルはクリックを奪わない。
- **detachで消えません**。layerのsource policyと同じく、出力を抜いても
  source policyは保持され、同じ出力名へ replug すると再適用される
  (scene/DOM/textureは破棄される)。現在のsource policyは
  `GET /api/state` の `tileSources` (`global`/`perOutput`/`outputs`) で確認できる。
- `GET /api/tiles` で定義一覧 (`items`/`count`/`maxTilesPerOutput`)。
- `GET /api/state` の `uiScenes[]` に tile scene が混在して並ぶ。
  `tile` フィールドが `null` なら overlay / layer / 装飾 scene、
  文字列ならそのタイルの scene (`sceneId` もタイルごとに独立)。
- タイル scene の DOM は `Nexus.dom.request({..., tile: "tile:0"})` で直接操作できる。
  `tile` 指定が無い場合は overlay scene への操作になる。
  timelineも `Nexus.timeline({tracks:[{tile:"tile:0", ...}]})` で対象にできる。

## Nexus.setTheme(patch) / Nexus.setThemeFor(outputName, patch)

テーマ (配色・フォント・角丸・文字サイズ倍率) を **CSS custom property** として
scene へ注入する。overlay / layer / 窓装飾のsceneが対象で、sceneごとに独立した
document を持つため、出力別のテーマがそのまま出力単位で効く。

```js
// 全出力共通のテーマ
Nexus.setTheme({
  dark: false,
  accent: "#ff8a3d",
  panel: "#20242c",
  radius: 14,
  font: "Noto Sans, sans-serif",
  fonts: { mono: "JetBrains Mono, monospace" },
  textScale: 1.1,
});

// 出力1だけ別のテーマ (global への相対差分)
Nexus.setThemeFor("HDMI-1", { accent: "#00ff88" });

// 出力1の独自テーマを解除 (global へ戻る)
Nexus.setThemeFor("HDMI-1", {});
```

`Nexus.theme.set(patch)` / `Nexus.theme.setFor(output, patch)` も同じ動作
(同一の Rust 側パスを通る)。

### patch のフィールド

| フィールド | 型 | 既定値 | 説明 |
|---|---|---|---|
| `dark` | boolean | `true` | 暗い背景か。`--nexus-scheme` として公開 (`dark`/`light`) |
| `accent` | string | `"#5b6cff"` | アクセント色 (主色) |
| `text` | string | `"#eaf2fb"` | 本文色 |
| `muted` | string | `"#8fa3b8"` | 補助文字色 (キャプション等) |
| `background` | string | `"#0d1117"` | 背景色 |
| `panel` | string | `"#16202e"` | パネル (バー/カード等) の背景色 |
| `panelAlt` | string | `"#1d2a3a"` | パネルの強調背景色 (hover 等) |
| `border` | string | `"#2b3a4a"` | 境界線色 |
| `radius` | number \| string | `10` / `"10px"` | 角丸半径。数値はpx扱い、stringは `"<n>px"` のみ (0〜64pxに丸める) |
| `font` | string | `"sans-serif"` | 基準フォント (CSS font-family) |
| `fonts` | object | `{}` | 名前付きフォント (`{mono:"monospace"}` → `--nexus-font-mono`) |
| `textScale` | number | `1.0` | 文字サイズ倍率 (0.5〜3.0に丸める) |

- 色は `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa` と
  `transparent` / `currentColor` / `inherit` / `initial` / `unset` / `none` のみ
  受理する。**それ以外 (CSS injection Attempt等) は patch 全体を拒否** する。
- フォント宣言は `;` `}` `{` `(` `)` `<` `>` `\` などを含まないこと
  (違反時はその項目だけ拒否)。
- 未知キーは前方互換のため無視される。

### 注入される CSS custom property

各出力のscene document の **先頭** に `<style>html{...}</style>` として注入され、
子要素へ継承される。

| 変数 | 由来 |
|---|---|
| `--nexus-accent` | `accent` |
| `--nexus-text` | `text` |
| `--nexus-muted` | `muted` |
| `--nexus-background` | `background` |
| `--nexus-panel` | `panel` |
| `--nexus-panel-alt` | `panelAlt` |
| `--nexus-border` | `border` |
| `--nexus-radius` | `radius` |
| `--nexus-font` | `font` |
| `--nexus-text-scale` | `textScale` |
| `--nexus-scheme` | `dark` → `dark`/`light` |
| `--nexus-font-<name>` | `fonts.<name>` |

```css
.bar {
  background: var(--nexus-panel);
  color: var(--nexus-text);
  border: 1px solid var(--nexus-border);
  border-radius: var(--nexus-radius);
}
```

- テーマの `<style>` は document の先頭に入るため、scene 側のCSSが
  **同詳細度** で `html`/`body` に custom property を宣言すれば上書きできる
  (CSSのsource order)。scene 側で独自の既定値を使いたい場合はこちらが便利。
- 変数は scene document の再構築で解決し直す。テーマ変更時は
  document を作り直して再描画する。
- `Nexus.configure({theme:{...}})` でも共有テーマを差分適用できる
  (他 `configure` キーと同じく次回pumpで適用)。

### 観測

- `GET /api/theme` → `{global:{...}, perOutput:{...}}`
- `GET /api/state` の `theme` → `{global, perOutput, effective:{<出力名>:{...}}}`
  (`effective` は global + その出力のpatchを合成した**有効テーマ**)
- `POST /api/theme` (bodyはpatch本体) / `POST /api/theme-for`
  (`{"output":"...","theme":{...}}`) はJSの `Nexus.setTheme` /
  `Nexus.setThemeFor` 相当。

## Nexus.setOverlay(html)

オーバーレイHTML差し替え。空文字で内蔵既定に戻す。

内蔵既定 (source未設定) のオーバーレイには、設定JSの失敗時に赤い
`config error` バナーが出ます。このバナーは **現在の設定エラー**
(`/api/errors` の `current`) だけを表示し、設定を再読込して成功すると
消えます。失敗の履歴 (`/api/errors` の `errors`) は残ります。

対応範囲は Servo 由来の Stylo による本物のCSSです
(`<style>` ブロック、class/id セレクタ、CSS変数、`@media`、flex/grid/table、
`position`、グラデーション、`border`、`box-shadow`、`transform`/`transition`/
`@keyframes` など)。詳しくは [`html-css.md`](html-css.md) を参照。

- `<img src="/ui/foo.png">`: アクティブテンプレートの `ui/` と各探索ルートの
  `_shared/` からPNGを読み込む。`width/height` 未指定なら画像の実寸。
  収め方は `data-fit="contain|cover|fill"` (既定 contain)。
- 部品集 `Nexus.ui` (col/row/text/button/panel/bar/menu/spacer/progress,
  theme, style) を使うと、これらのサブセットに沿ったHTMLを簡単に組める。
  詳細は [`templates/_shared/ui/README.md`](../templates/_shared/ui/README.md)。

## 画像・SVG アセット (`<img>` / `background-image` / `/ui/`)

overlay / layer のHTMLから、ローカルの画像アセットを読み込めます。

```html
<!-- 相対URL: テンプレートの ui/ (base) か /ui/ 名前空間へ解決 -->
<img src="icons/mute.png" style="width:24px;height:24px">

<!-- 絶対パス: 常に /ui/ 名前空間 -->
<img src="/ui/logo.svg" style="width:120px;height:40px">

<!-- CSS背景としても同じ -->
<div style="background-image:url(/ui/wall.png);background-size:cover"></div>
```

### 対応形式

| 形式 | 対応 | 備考 |
|---|---|---|
| PNG / GIF / JPEG / WebP | ○ | ラスター画像 |
| SVG | ○ | `viewBox` / `width` / `height` に対応 |
| BMP / TIFF 等 | × | 非対応 (画像として描画されない) |

### URLの解決

| 書き方 | 解決先 |
|---|---|
| `src="foo.png"` | base URL 相対。テンプレートの `ui/index.html` があればそこ、無い場合は `/ui/` 名前空間 |
| `src="/ui/foo.png"` | 常に `/ui/` 名前空間 |
| `src="file:///abs/path.png"` | 探索ルート配下の実ファイル (絶対パス) |

- **探索ルート**は「アクティブテンプレートの `ui/`」「各テンプレートの
  `_shared/`」「アクティブテンプレートのディレクトリ」です。
  アクティブテンプレートの解決は設定ファイルの出所 (既定/ `$NEXUS_CONFIG`/
  `--config`) に依存しません。`$NEXUS_CONFIG` で設定ファイルを明示した
  場合もテンプレートの `ui/` は探索ルートに入ります。
- `http:` / `https:` などの外部URLは **拒否** されます (空バイトで完了し、
  描画が pending で止まらないようにします)。`data:` URLも非対応です。
- 探索ルート外 Symbolic link での脱出は拒否されます (canonicalize 後に判定)。
- テンプレートの `ui/index.html` を読み込む場合は、そのパスが base URL になり、
  `src="foo.png"` は `ui/foo.png` として解決されます。

### キャッシュと上限

| 対象 | 範囲 | 上限 |
|---|---|---|
| 読み込みバイト | **プロセス共有** (LRU, 全sceneで共通) | 1ファイル 8 MiB / 全体 32 MiB / 128エントリ |
| decode済み画像 | **scene-local** (sceneのdocument内) | 16 Mpx (4096x4096) まで |

- 同じURLの画像は、**1つのscene内では1回だけdecode** されます (document内cache)。
- sceneを作り直す (HTML変更・viewport変更) とdecodeは再度行われますが、
  バイトの読み込みは共有LRUキャッシュから供給されます。
- ファイルサイズ上限・ピクセル上限を超えた画像は **描画されません**
  (エラーとして扱われ、sceneは壊れません)。

### 壊れた画像の扱い

壊れた画像 (存在しない / 形式が違う) は **sceneを落としません**。
その要素だけ描画されず、シーンの他の内容はそのまま描画されます。

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/state | python3 -m json.tool
```

- `uiScenes[].images[]`: sceneが読み込んだ画像
  (`url` / `kind` / `width` / `height`)。
  `kind` は `raster` (ラスター) / `svg` / `error` (読み込み失敗) /
  `loading` (まだ読み込み中)。`<img>` と `background-image` / `mask-image`
  の両方が対象で、壊れた背景画像も `error` として報告されます。
- `assetCache`: プロセス共有LRUキャッシュの統計
  (`entries` / `bytes` / `hits` / `misses` / `evictions` /
  `rejectedLarge` / `rejectedPixels` と各上限値)。

## Nexus.dom.* (文書の直接操作)

内蔵エンジン (Blitz) のscene-local documentを直接編集する。選択子は
`#id` / `.class` / `tag` / `[attr]` など CSS セレクタ。戻り値は
**`Promise<boolean>`**で、`true`=適用、`false`=セレクタ不一致/変化なし。
要求はメインループで適用されるため、`await`した判定結果は次のフレームで
確定します。

各メソッドの最後の引数にはoptionalな出力名を渡せます。省略時は
**focused scene → active output**の順で対象sceneを選びます。出力名が指定
されている場合は、その出力のdocumentだけを変更します。同じ出力名のlive outputが
複数ある場合、明示output contextはambiguousとして失敗し、`false`を返します。

```js
await Nexus.dom.setStyle("#clock", "color", "#9fe6a0");
await Nexus.dom.setText("#clock", "12:34");
await Nexus.dom.setHtml("#panel", "<b>Hello</b>");
await Nexus.dom.setAttribute("#panel", "data-state", "open");
await Nexus.dom.removeAttribute("#panel", "data-state");
await Nexus.dom.addClass("#panel", "active");
await Nexus.dom.removeClass("#panel", "active");
await Nexus.dom.toggleClass("#panel", "active");
await Nexus.dom.focus("#search");         // :focus を当てる
await Nexus.dom.scrollBy("#list", 0, 64); // CSS px。正の dy で下方向

// 出力名を指定 (どのメソッドでも最後のoptional引数)。
await Nexus.dom.setText("#clock", "12:34", "eDP-1");
await Nexus.dom.focus("#search", "HDMI-A-1");

// 窓装飾 scene を対象にする場合は payload に decoration (window id) を書く。
// output を省略すると、その窓が載っている出力が自動的に選ばれる。
await Nexus.dom.request({
  op: "setText",
  selector: "#close",
  text: "×",
  decoration: 3,
});
await Nexus.dom.request({ op: "focus", selector: "#search", decoration: 3 });

// 出力別 layer scene を対象にする場合は payload に layer (layer id) を書く。
// global layer は全出力に生成されるため、出力を省略するとそのlayerを持つ
// 出力すべてへ適用される (片方だけ更新されるのを避ける)。
await Nexus.dom.request({
  op: "setText",
  selector: "#deco-state",
  text: "deco clicks: 1",
  layer: "bar",
});
// 出力只想要是1つだけなら output で限定できる。
await Nexus.dom.request({
  op: "setStyle",
  selector: "#icon",
  prop: "background",
  value: "#7af",
  layer: "bar",
  output: "eDP-1",
});

// カスタムタイル scene (E-1c) を対象にする場合は payload に tile (タイル id) を書く。
// global タイルは全出力に生成されるため、出力を省略するとそのタイルを持つ
// 出力すべてへ適用される。
await Nexus.dom.request({
  op: "setText",
  selector: "#tile-label",
  text: "TILE 1",
  tile: "tile:0",
});
```

- `setText(selector, value)`は`value`を**literal text**として扱い、単一text nodeは
  in-place更新、混在した子要素は1個のtext nodeへ置換します。
  `<b>...</b>`等のmarkupは解釈されず文字列として表示されます。markupを生成する
  APIは`setHtml`です。
- `setHtml(selector, html)`は`html`をmarkupとしてparseし、対象要素の
  `innerHTML`相当を置換します。
- 構造DOM mutationがBlitzへ適用されると、直ちにlayout/paint treeを再buildします。
  したがって`setHtml`/`setText`で要素を差し替えた直後のhit-testは新しい
  layout/paint treeを参照し、古いchildへのstale参照は発生しません。
- 出力ごとにdocumentは独立するため、同じセレクタでも別出力のDOMへ서는
  変更できません。DOM focus state自体はscene-localですが、registry全体で
  keyboard/IME delivery targetとなるfocused sceneは **一つだけ**です。
- focused inputを`setHtml`等で削除・置換した場合や、focused inputへ
  `disabled`を追加した場合は、global focusを解除し、IME targetを無効化し、
  compositionを破棄します。blurred sceneのtext input値は保持されます。
- overlay sourceや出力size/viewportを変更してdocumentが差し替えられると、その
  sceneのDOM state (focus、text input、scroll) は破棄されます。そのsceneが
  global focus所持中ならglobal focusとIMEも解除されます。一方、既定オーバーレイの
  窓数と時計はdocument内のtextをin-place更新するため、時刻変化だけでDOM stateを
  破棄しません。
- `decoration` (window id) を指定すると、対象は**窓装飾 scene**になる。
  overlay / layer scene とは別 document なので、同じセレクタでも干渉しない。
  対象sceneが無い場合は `false` (no-op) を返す。
- `layer` (layer id) を指定すると、対象は**出力別 layer scene**になる。
  overlay / 窓装飾 scene とは別 document なので、同じセレクタでも干渉しない。
  global layer は全出力に生成されるため、出力を省略するとそのlayerを持つ
  出力すべてへ適用される。`output` を指定するとその出力だけを対象にする。
  `decoration` と `layer` を同時に指定した場合は `decoration` が優先される。
  対象sceneが無い場合は `false` (no-op) を返す。
- `tile` (タイル id) を指定すると、対象は**カスタムタイル scene**になる。
  overlay / layer / 窓装飾 scene とは別 document なので、同じセレクタでも
  干渉しない。global タイルは全出力に生成されるため、出力を省略すると
  そのタイルを持つ出力すべてへ適用される。`output` を指定するとその出力だけを
  対象にする。`decoration` > `tile` > `layer` の順に優先される。
  対象sceneが無い場合は `false` (no-op) を返す。
- `op:"focus"` は global focus が一つしか無いため、layer / tile 指定でも
  出力は1つ (出力名の順で最初) だけを対象にする。

## __nexus_on_element(ev) -> {handled?} | null

オーバーレイ内の **`data-nexus` 属性を持つ要素** の操作時に呼ばれる。
`kind` は `"click"` / `"enter"` / `"leave"` / `"focus"` / `"blur"`。
`{handled:true}` を返すとそのクリックは消費され、下のウィンドウへは流れない
(テンプレートが明示した要素だけが操作対象になる)。

```html
<button data-nexus="ok" id="ok">OK</button>
```
```js
globalThis.__nexus_on_element = (ev) => {
  if (ev.id === "ok") { doSomething(); return { handled: true }; }
  return null; // 消費しない
};
```
`ev = { type:"element", kind, tag, id, x, y, output, sceneId }`。

- `output`: eventが起きたsceneの出力名。
- `sceneId`: eventが起きたsceneのinstance ID (`Nexus.outputs()`の値と一致)。
- `enter`/`leave`: ポインタが `data-nexus` 要素へ出入りしたとき。
- `focus`/`blur`: クリックで `data-nexus` 要素へフォーカスが移ったとき
  (非操作領域のクリックで解除)。
- `click` のみ `{handled:true}` で消費できる。

> 内蔵エンジンは CSS `animation`/`transition`/`@keyframes`/`transform`、
> `:hover`/`:focus`、`overflow:auto` のホイールスクロールに対応する。
> 内容が変化している間はフレームを連続描画する (アイドル時は停止)。

## Nexus.setKeybinds(table)

宣言的キーバインド表の登録。空配列でRust内蔵既定に戻る。
設定例は `examples/keybinds-example.js` 参照。

```js
Nexus.setKeybinds([
  { mods: ["logo"], code: 28, action: "spawn:foot" },
  { mods: ["ctrl", "alt"], code: 36, action: "spawn:alacritty" },
  { mods: ["logo"], code: 24, action: "close" },
  // 長押しrepeatを無効化 (Enterで1回だけ実行したい場合など)
  { mods: ["ctrl", "alt"], code: 36, action: "emit:tile-add", repeat: false },
  // アクティブ窓が条件を満たすときだけ発火する
  { mods: ["logo"], code: 28, action: "emit:term-split",
    when: { appId: "foot", title: "shell" } },
]);
```

- `mods`: `logo`/`super`/`mod`、`ctrl`/`control`、`alt`、`shift`、
  `caps`/`capslock`、`num`/`numlock`、`altgr`/`iso_level3` の配列。
  列挙分が全て押下 (ロック系はON) で発火 (余分は許容)。XKBコードは押下時の
  `hotkey candidate: code=N` ログで実測できる
- `action`: `spawn:<cmd>` / `close` / `focus-next` / `focus-prev` /
  `reload` / `quit` / `emit:<name>`
- `repeat`: 省略時 `true`。`false` で長押し自動繰り返しを無効化する。
  (`emit` を矢印キー等で連続実行したい場合は既定のままでよい)
- `when`: 省略時は無条件。指定した項目だけをアクティブ窓に対して評価する。
  - `appId`: 完全一致 / `title`: 部分一致 / `cmd`: 完全一致
  - `workspace`: 表示ワークスペース (窓にWS指定が無ければ現在WS)
  - `floating` / `minimized` / `fullscreen` / `maximized`: 真偽値
  - アクティブ窓が無い、またはtoplevelでない場合は発火しない
- `emit:<name>` はJSへ `key` イベント (`{type:"key", name}`) を配送する
  (Atlas等のJS駆動操作用。`Nexus.on("key", e => ...)` で受ける)
- 不正エントリは警告して捨てる。表が空でない間はRust内蔵表は使われない
  (Esc終了は安全のため常時有効)

## Nexus.layout.* (窓配置ヘルパ)

`__nexus_on_layout` の座標計算を共通化する純関数群。`placements` 配列を返します。

```js
globalThis.__nexus_on_layout = (wins, out) =>
  Nexus.layout.columns(wins, out, { gap: 8, margin: 8 });
```

| 関数 | 説明 |
|---|---|
| `Nexus.layout.fullscreen(windows, output, {margin})` | 全窓を出力全面に重ねる |
| `Nexus.layout.rows(windows, output, {gap,margin})` | 縦に等分 |
| `Nexus.layout.columns(windows, output, {gap,margin})` | 横に等分 |
| `Nexus.layout.grid(windows, output, {cols,gap,margin})` | グリッド (既定 `cols=ceil(sqrt(n))`) |
| `Nexus.layout.masterStack(windows, output, {ratio,gap,margin})` | 左マスター＋右縦積み |
| `Nexus.layout.cell(col, row, {cols,rows,gap,margin}, output)` | グリッド1セルの矩形 `{x,y,w,h}` |
| `Nexus.layout.cells({cols,rows,gap,margin}, output)` | 全セル `[{col,row,x,y,w,h}]` |

- `windows` は `Nexus.windows()` の配列 (`{id,...}`)、`output` は `Nexus.output()`。
- 端数は丸め、各辺は最小1px。`opts` は省略可。

## __nexus_on_layout(windows, output, outputs) -> placements | v2 object | null

設定がこの関数を定義するとレイアウト計算を担当する。
引数は `[{id,x,y,w,h,active,title,appId,maximized,fullscreen,output,minimized,alwaysOnTop,workspace,floating,hidden}]` と
`{w,h}` (フォーカス出力) と `[{name,x,y,w,h,active,scale,usableX,usableY,usableW,usableH}]`
(付加は追加のみで旧設定と互換)。

`hidden:true` の窓も入力に含まれる (`hiddenBy:"js"` で除外した窓を再表示できる)。
`hiddenBy:"wm"` (最小化・別ワークスペース) の窓はwmが管理するため含まれない。

返値は次のいずれか:

- v1: 配置配列 `[{id,x,y,w,h,...}]` (従来通り)
- v2: `{ "placements": [...], "remove": [id...] }`
  (`patch`/`updates`/`windows` も placements の別名として受理)
- `null` / 未定義 / 不正 / 例外: Rust内蔵レイアウトへフォールバック

v2 の `remove` は指定窓をJS由来の非表示にする (`hiddenBy:"js"`)。

配置の拡張フィールド:

| フィールド | 既定 | 説明 |
|---|---|---|
| `hidden` | false | trueで除外 (spaceから外して保持。復帰はfalse指定か`focus`で) |
| `z` | — | 数値昇順に重ねる (指定がある場合のみ。フォーカスは不変) |
| `output` | 主出力 | 所属出力名。不明名は警告して主出力扱い |
| `bufW`/`bufH` | 表示同値 | backing canvasサイズ (光学ズーム用)。指定時はconfigureがcanvasに追従し、表示はGPUスケールされる (内容ごと縮小、再流動なし)。省略時は表示サイズにconfigure |
| `minW`/`minH` | 1 | タイル窓の表示サイズ下限px (v2。フロート窓には適用しない) |
| `maxW`/`maxH` | 無制限 | タイル窓の表示サイズ上限px (v2。`max < min` の場合はminを優先) |

```js
// 光学ズーム: canvasは全画面相当を維持し、表示だけタイルに縮小
{ id: w.id, x: 0, y: 0, w: 240, h: 135, bufW: 1920, bufH: 1080 },
```

```js
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};

// 例: フルスクリーン窓はそのまま、非アクティブを除外、zで重ね順指定
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w, i) => ({
    id: w.id, x: 0, y: 0, w: output.w, h: output.h,
    hidden: !w.active && windows.length > 2,
    z: w.active ? 1 : 0,
  }));
};

// v2: 制約付き配置 + 明示削除
globalThis.__nexus_on_layout = (windows, output) => ({
  placements: windows.map((w) => ({
    id: w.id, x: 0, y: 0, w: output.w, h: output.h,
    minW: 320, minH: 200, maxW: 1600,
  })),
  remove: windows.filter((w) => w.minimized).map((w) => w.id),
});
```

含まれない窓には触らない (除外と同等扱いではない。明示除外は`hidden:true`)。

## __nexus_on_transition(kind, win) -> {duration?,easing?,fade?,slide?} | null

個別トランジション指定。`kind`は`"open"`|`"move"`|`"zoom"`、`win`は
`{id,x,y,w,h,title,appId}` (目標値)。表示サイズが変化するレイアウト
(ズーム・リサイズ) は`"zoom"`で渡され、既定は`animations.zoom`が使われる。
返値の省略項目は全体設定 (`Nexus.configure({animations})`) にフォールバック。
未定義・null・例外時は全体設定を使う。

```js
globalThis.__nexus_on_transition = (kind, win) => {
  if (kind === "open") return { duration: 350, easing: "cubic-out", fade: true };
  if (kind === "zoom") return {}; // animations.zoom に任せる
  if (/firefox/i.test(win.appId || "")) return { duration: 120, fade: false };
  return null;
};
```

## __nexus_on_style(win) -> {effects?, window?} | null

窓ごとの見た目を返すフック。`win` は
`{id,title,appId,active,maximized,fullscreen}`。
レイアウト・フォーカス・タイトル/状態の変化時にだけ呼ばれ、結果は
窓IDごとにキャッシュされる (毎フレームではない)。未定義・null・例外時は
`Nexus.configure({effects, window})` の全体設定を使う。

```js
globalThis.__nexus_on_style = (win) => {
  if (/firefox/i.test(win.appId || "")) {
    return { effects: { borderColor: "#ff8a3d", shadowColor: "#3a1a00" } };
  }
  if (!win.active) {
    return { effects: { dimStrength: 0.32, radius: 0 } };
  }
  return null;
};
```

- `effects`: `Nexus.configure({effects})` と同形。指定キーだけ全体設定を上書きする
  (`enabled` / `shadows` / `dim` / `dimStrength` / `radius` / `shadowColor` /
  `shadowOpacity` / `shadowBlur` / `shadowOffsetX` / `shadowOffsetY` /
  `borderWidth` / `borderColor`)。
- `window.titlebar`: その窓だけタイトルバー表示を上書きする
  (省略時は `Nexus.configure({window:{titlebar}})`)。

## __nexus_on_decoration(win) -> {html?, inset?, input?} | null

窓ごとの装飾 (window decoration) scene を返すフック。`win` は
`{id,title,appId,active,hovered,maximized,fullscreen}`。

- `html`: 窓の周囲に敷く HTML/CSS frame。空文字 / 未指定 / null なら装飾なし
  (server-side の固定装飾がそのまま有効)。
- `inset`: 窓の周囲へ出す余白 (logical px)。既定 0、上限 256。装飾 scene の
  viewport は「窓 + inset*2」になる。
- `input`: 装飾 scene が pointer / keyboard 入力を受け取るか。既定 `false`
  (client へ素通し)。`true` のときだけ pointer routing へ参加する。

フォーカス・hover・タイトル/状態・レイアウトの変化時にだけ呼ばれ、結果は
窓IDごとにキャッシュされる (毎フレームではない)。未定義・null・例外時は
装飾なし。

```js
globalThis.__nexus_on_decoration = (win) => {
  const active = win.active;
  const color = active ? "#ff8a3d" : "#3a5a8a";
  return {
    // inset 32 / border 8px なので CSS inset は 24px (= 32 - 8)。
    // これだと ring の内側が窓の縁に接する (隙間が出ない)。
    html: `<style>html,body{margin:0;background:transparent}
      .frame{position:absolute;inset:24px;border:8px solid ${color};border-radius:12px}
      .close{position:absolute;right:4px;top:4px;width:20px;height:20px}
      </style>
      <div class="frame"></div>
      <button class="close" data-nexus="close"></button>`,
    inset: 32,
    input: true,
  };
};
```

- 描画順は `background → decoration → window → layer → overlay`。装飾は
  **窓より背面**に敷かれる (frame の内側は透け、窓が前面)。
- 装飾 viewport は「窓 + inset*2」なので、`inset` は **窓の周囲に空ける
  幅**である。ring (border) を窓へ密着させたい場合は、CSS の `inset` を
  `inset - border幅` にする (例: `inset:32` + `border:8px` なら
  `.frame{inset:24px}`)。そうすると ring の内側がちょうど窓の縁に接する。
  `inset:0` のままだと ring の内側と窓の間に `border幅` 分の隙間が出る。
- 装飾 viewport は窓の `inset*2` 分だけ広がるため、窓どうしの間隔が
  `inset*2` 未満だと 2 窓の装飾が重なる。レイアウトの `gap` は
  `inset*2` 以上にする (例: `inset:32` なら `gap >= 64`)。
- レイアウトでは **画面端から窓までの実距離は `margin + gap`** になる
  (`margin` は出力余白、`gap` は窓の間隔と外周余白の両方に効く)。
  画面端の余白も確保したいなら `margin + gap >= inset` 以上にする
  (BAR / VEIL などの layer を上に置く場合は `inset + layer厚`)。
- 装飾 scene を持つ窓では server-side の固定装飾 (dim / titlebar / border) が
  無効化される。shadow は従来どおり server-side が残す。
- `input:true` のとき、装飾は pointer routing へ参加する。ただし
  **窓本体 (client 所有領域) の pointer は client へ素通し**し、装飾は
  inset の枠部分だけを受け取る。層 (layer) より背面 = 低優先。
- 窓が閉じた時 (XDG toplevel 破棄 / X11 unregister) には装飾 scene の
  DOM / texture / focus / hover も破棄される。
- 装飾 scene にも overlay と同じ global focus 1 つの制約 applies。
  `Nexus.dom.request({..., decoration: winId})` で装飾 scene を直接操作できる。


## Nexus.setInputPolicy(obj) -> Promise<bool>

クリック・ドラッグ・フォーカスの振る舞いを宣言する。省略キーは現状維持
(初回の既定は従来と同じ)。設定は即時反映され、次のクリックから効く。

```js
Nexus.setInputPolicy({
  clickToFocus: true,          // クリックでフォーカスを移す (既定 true)
  raiseOnClick: true,          // クリックした窓を最前面へ (既定 true)
  blurOnBackgroundClick: true, // 背景クリックで全窓のフォーカスを外す (既定 true)
                                 // sceneのinteractive要素 (data-nexus) へのクリックは
                                 // 背景クリックではないのでwindowをblurしない
  focusNewWindows: true,       // 新規窓に自動フォーカス (既定 true)
  dragButton: "left",          // "left"|"middle"|"right" またはボタン番号 (既定 "left")
  dragMods: ["ctrl", "alt"],   // 移動ドラッグに必要な修飾キー (既定 ["ctrl","alt"])
  resizeButton: "right",       // フロート窓リサイズのボタン (既定 "right")
  resizeMods: ["ctrl", "alt"], // リサイズに必要な修飾キー (既定 ["ctrl","alt"])
});
```

例: クリックでフォーカスを移さず、Super+右ドラッグで移動する。

```js
Nexus.setInputPolicy({
  clickToFocus: false,
  raiseOnClick: false,
  dragButton: "right",
  dragMods: ["logo"],
});
```

## Nexus.setInputCapture(obj) -> Promise<bool>

生入力を `__nexus_on_input` へ流すか、グラブするかを宣言する。
すべて既定OFF。必要な種別だけ有効化する (pointer motionは高頻度なので注意)。

```js
await Nexus.setInputCapture({
  pointer: true,       // pointer motion / button を渡す
  keyboard: true,      // key press / release を渡す
  axis: true,          // wheel / touchpad を渡す
  grabPointer: false,  // フックが pass を返さない限り pointer を消費
  grabKeyboard: false, // フックが pass を返さない限り key を消費
});
```

グラブ中は「既定で消費」になり、`__nexus_on_input` が `{pass:true}` を
返したイベントだけがクライアント・WM・キーバインドへ流れる。
終了キー (`Ctrl+Alt+Esc` / `Super+Esc`) もフックの後に評価されるため、
グラブ中でもフックが `pass` を返せば通常どおり終了できる。

## Nexus.setWindowFlags(id, obj) -> Promise<bool>

ネイティブの窓管理状態を宣言する。省略キーは現状維持。
`floating` を指定すると `__nexus_on_layout` のタイル配置より優先され、
Ctrl+Alt+左ドラッグで移動、Ctrl+Alt+右ドラッグで右下角をリサイズでき、
結果の位置とサイズが保持される (ボタン/修飾キーは `setInputPolicy` で変更可)。
`minimized`/`workspace` はレイアウト結果より優先して非表示にする。
`workspace: null` は全ワークスペース表示。`Nexus.focus(id)` は最小化を解除し、
別ワークスペースの窓ならそのワークスペースへ切り替える。

```js
await Nexus.setWindowFlags(win.id, {
  floating: { x: 120, y: 80, w: 640, h: 400 }, // null でタイルへ戻す
  minimized: false,
  alwaysOnTop: true,
  workspace: 0,                                 // null で全WS
});
```

## Nexus.setWindowRules(rules) -> Promise<bool>

宣言的ウィンドウルールを登録する。条件は `appId`/`title`/`cmd` の
大文字小文字を無視した部分一致 (文字列または配列でOR)。複数ルールが一致した
場合は記述順に適用し、後勝ち。登録時点で既存の未変更窓にも再適用する。
ユーザーが `setWindowFlags`/ドラッグで明示変更した窓には再適用しない。

| キー | 値 | 説明 |
|---|---|---|
| `appId`/`title`/`cmd` | 文字列 / 文字列配列 | 条件 (省略時は常に一致) |
| `floating` | bool / null / `{x,y,w,h}` | フロート化。null/falseで解除 |
| `workspace` | 数値 / null | 表示WS。nullで全WS |
| `alwaysOnTop` | bool | 常に前面 |
| `minimized` | bool | 最小化 |
| `output` | 出力名 / null | 窓を指定出力へ固定。nullで解除 (ルールが唯一の情報源) |
| `fullscreen` | bool | 一致した窓を全画面化 / 解除 |
| `consumeCloseKeys` | bool | focused 時に Ctrl+W / Ctrl+Q / Alt+F4 / Ctrl+Shift+W を消費し、クライアントへ渡さない |

未知キー・型不正は拒否 (`/api/window/rules` は400)。
`output` / `fullscreen` / `consumeCloseKeys` は汎用ルールで、外部ホスト
(`nexus-web-host` 等) が `POST /api/rules` で追記する用途にも使う
(`POST /api/rules` は設定ルールを上書きせず、`DELETE /api/rules` で追記分だけ解除)。
モーダルダイアログ (`xdg-dialog`) は自動的にフロートする。

```js
Nexus.setWindowRules([
  { appId: ["pavucontrol", "nm-connection-editor"], floating: true, alwaysOnTop: true },
  { title: "Picture-in-Picture", floating: { x: 40, y: 40, w: 480, h: 270 } },
]);
```

## Nexus.setWorkspace(index) -> Promise<bool>

アクティブワークスペースを切り替える (既定0)。`workspace` を指定した窓は
一致する間だけ表示される。省略した窓は全ワークスペースで表示される。

```js
await Nexus.setWorkspace(1);
```

## __nexus_on_input(ev) -> {handled?, pass?} | null

生入力フック。戻り値の意味:

| 戻り値 | 動作 |
|---|---|
| `{handled:true}` | 消費。クライアント・WM・キーバインドへ流さない |
| `{handled:false}` / `{pass:true}` | 通常処理へ流す |
| `null` / 未定義 / 戻りなし | グラブ中なら消費、それ以外は通常処理 |

イベント `ev`:

```js
// key: code はXKBコード (設定の setKeybinds と同じ)
{ type:"key", code:38, pressed:true,
  mods:{ctrl,alt,shift,logo,caps,num,altgr} }

// ポインタ系は logical px。hit はイベント時点の最前面窓IDとMark名
{ type:"pointer-motion", x:640, y:360, dx:4, dy:-2,
  hit:{window:3, mark:"tile:1"} }
{ type:"pointer-button", button:272, pressed:true, x:640, y:360,
  mods:{...}, hit:{window:3, mark:null} }
{ type:"pointer-axis", dx:0, dy:-15, source:"Wheel", x:640, y:360,
  hit:{window:3, mark:null} }

// ジェスチャ (疑似入力専用。実入力はDRM/libinput移行後)
{ type:"gesture-swipe-begin", fingers:3 }
{ type:"gesture-swipe-update", dx:12, dy:-4 }
{ type:"gesture-swipe-end", cancelled:false }
{ type:"gesture-pinch-begin", fingers:2 }
{ type:"gesture-pinch-update", dx:0, dy:0, scale:1.05, rotation:0.0 }
{ type:"gesture-pinch-end", cancelled:false }
{ type:"gesture-hold-begin", fingers:3 }
{ type:"gesture-hold-end", cancelled:false }
```

ジェスチャは `__nexus_on_input` に渡ると同時に `PointerHandle` へ流れ、
ポインタフォーカス面があれば `zwp_pointer_gestures_v1` のクライアントへ配信される。

```js
globalThis.__nexus_on_input = (ev) => {
  if (ev.type === "key" && ev.pressed && ev.code === 9) {
    // Esc をコンポジタ側で使う
    return { handled: true };
  }
  return { pass: true };
};
```

## Nexus.hitTest(x, y) -> {window, mark}

直近レイアウト時点のシーンから、`(x,y)` を含む最前面の窓と
最前面の名前付きMarkを返す (同期)。窓は `{id,x,y,w,h}`、無ければ `null`。
光学ズーム中でも表示座標 (logical px) で判定する。

```js
const { window, mark } = Nexus.hitTest(120, 80);
if (mark) console.log("mark", mark);
else if (window) console.log("window", window.id);
```

## IME / 多言語入力 (text-input-v3 + input-method-v2)

特定言語に依存しない。コンポジタは次の2つのグローバルを広告する:

- `zwp_text_input_manager_v3` … アプリ側 (GTK/Qt/Electron等) の入力欄
- `zwp_input_method_manager_v2` … IME側 (fcitx5 / ibus / uim 等)

アプリとIMEの間の commit_string / preedit_string / delete_surrounding_text、
キーボードグラブ、カーソル位置に応じた候補ウィンドウ再配置はコンポジタが
自動で橋渡しする。日本語・中国語・韓国語・ベトナム語など、**使用するIMEが
対応している言語ならそのまま入力できる** (コンポジタ側に言語別コードは無い)。

候補ウィンドウ (input-method popup surface) は対応するウィンドウに追従して
描画され、最前面 (カーソルの直下) に表示される。

セットアップ例:

```sh
# fcitx5 を input-method-v2 で起動 (Wayland接続)
fcitx5 --replace -d
# 環境変数 (アプリ側が text-input-v3 を使う)
export GTK_IM_MODULE=wayland QT_IM_MODULE=wayland XMODIFIERS=@im=fcitx
```

観測: `GET /api/ime` が `{available, protocols, keyboard_grabbed, popups,
focused_window}` を返す。IMEが繋がると `keyboard_grabbed` や `popups` が変化する。

### 内蔵オーバーレイのテキスト入力

内蔵オーバーレイの `<input data-nexus="...">` はクリックでフォーカスし、
ラテン文字と編集キー (矢印/Backspace/Home/End/Tab/Enter) を直接受け付ける
(この間キーは下のウィンドウへ流れない)。外部IME (fcitx5等) による変換入力にも
対応しており、候補ウィンドウはカーソル位置に追従する。詳細は
[`ime.md`](ime.md) を参照。

```html
<input data-nexus="query" placeholder="Search" />
```
`data-nexus` は入力要素自身に付けること (祖先に付けるとフォーカスが移らない)。

registry全体でkeyboard/IME recipientは一つだけです。別sceneへfocusを移すと
旧sceneのeditor値とscroll stateは保持されますが、blurred sceneはIME eventの
recipientにはなりません。IME targetは`(sceneId, generation)`で識別し、
payload受信targetと現在targetの一致を必須とします。`done.serial`が既知の
commit epochならそのtargetも照合し、target不一致の古いtransactionだけを
dropします。protocol仕様のserial 0/unknown serialでは受信済みpayloadを
dropしません。focused inputの削除・置換と`disabled`追加は古いtargetと
pending transactionを破棄します。source/viewport差し替えとoutput unplugでも、
対象sceneがglobal focus所持中なら同じcleanupを行います。

server-side text-input focusの切替は、旧focusがあり接続中IMEがあれば旧IMEの
deactivate → `enter`を受けた全text-input objectへの`leave`/active object clear →
新focus設定とgeneration更新 → focused clientの全text-input objectへの`enter`の順で
ordered protocol transitionとして行います。keyboard focusは別contractで
維持されます。詳細は[`ime.md`](ime.md)を参照してください。

## layer-shell (バー/パネル/壁紙)

`zwlr_layer_shell_v1` に対応している。waybar / swaybg / mako など通常の
layer-shell クライアントをそのまま起動できる。JS API は不要。

- 描画順: Background → Bottom → 通常窓 → Top → Overlay → IME候補 → カーソル
- XDG/X11 window、layer、IME候補、session-lock、cursor surfaceは、各surface treeと
  popupを含むgroupを内部でbottom-to-top（root → subsurface → より上の
  subsurface）へ正規化します。window間・layer間・popup間のz-orderは維持し、
  closing windowは破棄時のslotを保持します。
- 入力: Overlay/Top は通常窓より優先。クリックした面が
  `keyboard_interactivity` を要求していればキーボードフォーカスを移す
- `exclusive_zone` は Smithay の `LayerMap` が処理し、レイヤー面の
  anchor/size/margin 変更はコミット時に再配置される
- fractional-scale時はlayer-shellのgeometryとrender位置がSmithay 0.7.0の
  `LayerMap` (scale→round→transform) と`Space` (transform→scale→ceil) の
  丸め順差で最大1pxずれる既知制限があります。privateな`LayerMap` geometryを
  application側からは補正できないため、**追加の**local dependency patch
  (丸め順の統一またはpublic geometry API)が必要です。同梱しているXDG role
  validation / ordered text-input focus patchはこのF5制限を修正しません
- 排他ゾーンは内蔵グリッド (`compute_rust_grid`) の最大化/タイル配置にも反映される
  (`Nexus.output().usable` と同値)
- レイヤー面のポップアップ (メニュー等) も追従描画する
- `capabilities()` に `layer-shell` が含まれる

## その他の対応プロトコル

いずれもクライアント側から使え、JS API は不要。`capabilities()` に列挙される。

| プロトコル | 挙動 | capability |
|---|---|---|
| `zwp_pointer_constraints_v1` | focus/有効region成立後にlocked/confinedをactive化。XDG subsurface/popupはleaf-local座標で判定。lockedはabsolute motionを停止し、absolute入力から算出したdeltaもrelative-pointer eventとして維持。confinedも領域外ではabsolute位置を保持してmotionを停止するが、clipping前のrelative motionは維持 | `pointer-constraints` |
| `zwp_keyboard_shortcuts_inhibit_v1` | 有効化中はコンポジタのホットキーを抑止しキーを面へ流す | `keyboard-shortcuts-inhibit` |
| `zwlr_data_control_v1` | クリップボードマネージャ (wl-clipboard等) 向け。primary選択も可 | `data-control` |
| `ext_data_control_v1` | wlr-data-controlの後継。クリップボードマネージャ向け。primary選択も可 | `ext-data-control` |
| `wp_tearing_control_v1` | ヒントを受理 (winitのため描画には未反映) | `tearing-control` |
| `ext_session_lock_v1` | lock要求直後から通常描画/入力を停止。pendingはopaque blackのみ表示し、全出力のblack frame present後だけ`locked`を送出、その次frameからlock contentを表示。surface破棄時はblack fallback、denied objectはactive lockから隔離 | `session-lock` |
| `zwlr_output_manager_v1` | 全headをちょうど一度ずつ設定するconfiguration状態機械。test/apply、stale serial、protocol error、apply後・hotplug時のmanager通知を実装。DRM hardware mode切替は opt-in (`NEXUS_DRM_HARDWARE_MODESET=1`)、physical output disableも opt-in (`NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1`)、monitor transform変更も opt-in (`NEXUS_DRM_HARDWARE_TRANSFORM=1`) | `output-management` |
| `zwlr_screencopy_manager_v1` | 出力を wl_shm バッファへコピー (grim等)。`capture_output`/`capture_output_region`、`copy`/`copy_with_damage` (ready前に全画面 `damage`)、`flags`(y-invert)/`ready`/`failed`。dmabuf コピーとカーソル除外は未対応 | `screencopy` |
| `zwp_pointer_gestures_v1` | swipe/pinch/hold のグローバルを広告。疑似入力 (`/api/input` の `gesture-*`) で `PointerHandle` へ流せる (実入力はDRM後) | `pointer-gestures` |
| `zxdg_exporter_v2` / `zxdg_importer_v2` | サーフェスを他クライアントへエクスポート/インポート (タブ共有等) | `xdg-foreign` |
| `wp_security_context_manager_v1` | サンドボックス用の隔離ソケットを作成し、接続クライアントを追跡する | `security-context` |

### `zwp_pointer_constraints_v1` の実挙動

- constraint要求直後ではなく、**対象surfaceが現在のpointer focusを持つ** かつ
  cursorが有効region内にある後に `locked` / `confined` を送ります。
- 有効regionは「committed underlying `wl_surface` bounds・surface input region・
  constraint region」の交差です。constraint regionがnullのときはsurface input
  regionを使います。XDG window geometryがsurface-local offsetを持つ場合は、その
  offsetを光学ズーム倍率でscaleせず、global→surface-local座標へ戻します。
- locked中は `wl_pointer.motion` を送りません。相対入力に加え、absolute入力から
  算出したdeltaも `zwp_relative_pointer_v1.relative_motion` として維持します。
- confined中は有効region外へのabsolute motionで位置を保持し、`wl_pointer.motion`も
  送りません。ただしclipping前のunclipped relative motionは
  `zwp_relative_pointer_v1.relative_motion` として維持します。別surfaceのhit target
  へfocusを移して拘束をbypassすることはできません。
- persistent constraintはfocus regain後に再active化できます。対象surfaceの
  unmap/destroy時には拘束を解除します。
- XDG windowのfocus/hit-testはsubsurface/popupを含む実際のleaf surfaceを対象にします。
  constraintのgeometry、有効region、motion座標も同じleaf-local座標系で判定し、
  layer-shellのroot/childもcommitted surface-local bounds/input regionで扱います。

### `ext_session_lock_v1` の実挙動

- `lock()`受理直後から **pending** となり、通常の描画内容とkeyboard/pointer/
  button/axis/touch入力を止めます。pending中はlock surfaceの内容ではなく
  opaque blackだけを各出力へ表示します。
- clientは各 `wl_output` に対してlock surfaceを作り、configureへ応答します。
  最初のack前のcommit、null buffer、ack済み寸法と一致しないcommit、
  不正/重複ack serialはprotocol errorです。
- `locked` eventは全出力のopaque black frameがpresent境界を越えた後にだけ送ります。
  physical presentを保証できるbackendはDRMだけで、vblank完了を境界に使い、
  Winitのswap submitは
  証拠にしません。Winitはscan-out通知がないためdeadlineで`finished`になります。
  headlessの明示simulation opt-inはprotocol状態機械のテスト専用で、physical
  evidenceではありません。
- `locked` eventの次frameからlock surface contentを表示します。
- 全出力のopaque black frameが2秒以内にpresentできない場合、requestは
  `finished` で終了します。lock surfaceが未作成の出力やunderlying `wl_surface`
  の破棄、`ext_session_lock_surface_v1` resource単独の破棄は、locked中も
  opaque black fallbackです。resource単独破棄はNexus側Dispatchのdestroy
  callbackで検出します。
- pending中のlock object destroyはrequestを破棄して通常状態へ戻し、同一接続で
  新しいlock object/output_surfaceを生成して再試行できます。pending中のclient切断も
  同じabort動作です。locked event送信後の切断ではprotocol仕様どおりsessionを
  unlockせず、opaque black fallbackのままlockedを維持します。
- unlock時はlock前のkeyboard/pointer focusとclipboard focusを復元します。
- session-lock権限は `NEXUS_SESSION_LOCK_CLIENTS` で許可します。各項目は
  PATH検索名または絶対pathとしてcanonical path + device/inode + size/mode/owner/ctimeを
  照合し、root/current user所有・group/other非書込・絶対PATH directoryを要求します。
  未設定または空文字なら **誰も許可しない** fail-closed動作です。項目ごとの
  解決は独立し、1項目の失敗・相対path・不正権限で他の有効項目を無効化しません。
  許可snapshotは起動時に固定され、global bind時はconnection credentialのPIDを
  `/proc/<pid>/exe` で再照合します。接続済みfdの委譲やbind後の`exec`では既に得た
  接続権限は維持され、`LD_PRELOAD` や起動前のsame-user改変も判別できません。
  強い境界にはcompositor-launched helperのinherited fd/token等が必要です。

#### session-lock secure recovery (takeover, D-4)

- 当リポジトリの `ext-session-lock-v1` (wayland-protocols 0.32.13) に
  **`authenticate` request は存在しません**。認証は **client 責務** であり、
  compositor へ成功を伝える手段は **`unlock_and_destroy` のみ** です。
  そのため compositor は「Compositors may allow a new client to create an
  ext_session_lock_v1 object and take responsibility for unlocking the session」を
  **compositor policy** として許可し、**takeover (引き継ぎ)** を実装しています。
- **takeover 条件** (すべて満たす場合のみ):
  1. 现任 owner の client が死亡している (`owner_dead`)。
  2. recovery client が **別 allowlist** `NEXUS_SESSION_LOCK_RECOVERY_CLIENTS`
     に含まれる (`NEXUS_SESSION_LOCK_CLIENTS` とは別。画面を奪う操作のため
     独立に認可する)。
- owner が生存中の二重 lock は `finished` で拒否します。allowlist 未設定は
  **空リスト＝誰も引き継げない** fail-closed 動作です。recovery client の
  identity は要求時の connection credential (`/proc/<pid>/exe`) で照合します。
- **状態機械**: `LockPhase` は `Idle` / `Pending` / `RecoveryPending` / `Locked`。
  `RecoveryPending` は **session は locked のまま** で、lock surface を
  持ち替える前の black fallback 状態として通常 content を隠し、入力隔離も
  維持します。`saved_input` は元の lock 時の値を保持し、最終 unlock で復元します。
- **owner モデル**: `LockOwner::Primary` / `LockOwner::Recovery` と
  `owner_generation` (monotonic。引き継ぎごとに増加し unlock 後も維持) を持ちます。
  `/api/stats/frame` の `session_lock_owner` (`none`/`primary`/`recovery`)、
  `session_lock_owner_generation`、`session_lock_recovery_available`
  (现任ownerが死亡していて引き継ぎ可能か) で観測できます。
- **失敗時は unlock しない**: 引き継ぎの失敗 (lock frame deadline 超過・recovery
  client の切断) は **session を locked のまま** 維持します
  (`abort_recovery` は owner を Primary/死亡扱いに戻し、次の recovery client が
  引き継げる状態へ戻す)。protocol 上、client が死亡した session を
  compositor が勝手に unlock してはならないためです。
- **stale primary 防护**: `unlock_and_destroy` は `lock_resource` の identity 一致
  (`is_active_lock`) を要求します。現 owner 以外の lock object からの unlock は
  `invalid_unlock` protocol error です。
- **recovery UI は client 側** で描画します (lock surface へ SHM buffer)。
  compositor の overlay/DOM pipeline は lock 中 bypass されるため再利用できません。
  参照実装は `examples/fake-session-lock-recovery.rs` です。token 比較は
  **定数時間比較** で行い、token は `NEXUS_RECOVERY_TOKEN` または
  `NEXUS_RECOVERY_TOKEN_FILE` (既定 `~/.config/nexus/recovery.token`) から
  読みます。**PAM 等の OS 認証 backend 連携は production 側の課題** で、
  本実装には含まない (token 検証は client 責務)。
- `unlock_and_destroy` の直後に client が exit する場合は、protocol 規定どおり
  `wl_display.sync` (roundtrip) で **server が request を処理した事** を確認して
  から切断します。flush だけだと server が切断を先に処理し、session が
  locked のまま残ります。
- **対話モードの keymap 取得**: recovery client が token をキーボード入力で
  受け取るには `wl_keyboard` が必要です。`wl_keyboard` は global ではないので
  `wl_seat.get_keyboard` 経由で取得します。加えて keymap fd は SCM_RIGHTS で
  受け取った **sender と同じ open file description** を共有するため、file offset
  も共有されます。先に別の client が keymap を読んでいると offset が末尾にある
  ので、**0 へ seek してから event の `size` バイトだけ読む** 必要があります
  (mmap と同じ扱い)。さもなくば keymap が空になり、key event を解釈できません。
  参照実装の `examples/fake-session-lock-recovery.rs` は状態ファイルに
  `keymap=true` を出力するので、keymap の受領を観測できます。
- **入力バッファには token の実文字だけが入る**: `Enter` / `Backspace` / `Esc`
  は「文字」ではなく操作なので、入力バッファには積まれません。状態ファイルの
  `typed=` は **実文字数** なので、進捗表示としてそのまま使えます
  (`Enter` で文字数は増えません)。`Backspace` は直前の1文字を **削除** します
  (削除しないと typo を修正できません)。token が違うと `Authentication failed`
  が出て入力欄はクリアされるので、そのまま打ち直せます。
- **`wl_keyboard.key` は evdev keycode** (xkb keycode ではない): protocol の
  `wl_keyboard.keymap` は「xkb keycode を得るには key event の keycode に 8 を
  足す」と明記しています。compositor もこれに従います (物理キーボード:
  xkb keycode − 8、virtual-keyboard: evdev keycode のまま)。+8 を忘れると
  keymap の **別のキー** へ解決され、`Backspace` が `5` キー、`Enter` が `t`
  キーになります (文字として数えられ、token も全部化ける)。
- **修飾キーは押している間だけ効く**: `Shift` / `Ctrl` / `Alt` は key event の
  press で **保持** し、release event で離す必要があります。press ごとに
  押して離すと `xkb_state` の修飾状態も解除済みのため、Shift+letter が小文字
  のままになります (token に大文字が含まれると認証できなくなる)。
  修飾キー自体は文字として数えません。
- **合成入力は lock 中に drop されます**: `POST /api/input` の疑似入力は
  session lock が active な間は意図的に無視されます (bridge token 保持者が
  lock を迂回できないようにするため)。実キーボードからの入力は lock surface
  の client へ配送されるため、recovery UI の token 入力は実キーボードで
  行えます。

### `zwlr_output_manager_v1` の実挙動

- head/mode/transform/scale/positionを広告し、configurationのTest/Applyを実装します。
- configurationでは現在の全headを **ちょうど一度ずつ** enableまたはdisableする必要があり、
  duplicate/omitted headはprotocol errorです。Test/Apply後のrequestとproperty重複も
  protocol errorです。
- 別headのmodeを指定するとprotocol errorです。custom modeは寸法positive、
  refresh非負が条件で、refresh `0` はunspecifiedとして正当です。
- manager serialより古いconfigurationは `cancelled`、未対応のhardware mode変更・
  physical output disable・monitor transform変更は `failed` です。誤ったsuccessは
  返しません。
- 出力scaleの共通サポート範囲は0.5〜4.0です。0/負数は `invalid_scale` protocol
  error、範囲外の正のscaleはconfiguration `failed` として扱います。
- Apply成功後はhead変更・layer-shell再配置と新しい `manager.done` を通知します。
  manager recordはclient切断callbackで回収し、1clientあたり8件・全体64件へ制限します。
  上限超過時は新規managerへ `finished` を送ってserver resourceも無効化します。
- `manager.stop` はmanagerのevent購読を終了するrequestです。managerへ `finished` を
  送ってserver resourceを無効化しますが、monitorが unplugされたわけではないため、
  残存するhead/modeには `finished` を送りません。head/modeの `finished` は実際の
  hotplug retraction時だけ送ります。
- live output setが変わるとserialを進め、removed headへ `finished`、added headを
  再広告して新しい `manager.done` を通知します。変更前に作られたconfigurationは
  `cancelled` になります。
- **DRM hardware mode切替**は `NEXUS_DRM_HARDWARE_MODESET=1` のときだけ有効
  (opt-in)。このとき `set_mode` で選んだmodeをconnectorが持つmodeへhardware
  modeset (kernelのatomic commit) し、実commitが完了してから `succeeded` を
  返します。-opt-in時はsoftware fallbackとして `failed` です。
  - `Test` は適用可否の検査だけで、connectorが持たないmodeやcustom modeは
    `failed` になります (hardwareでは設定できません)。
  - `Apply` の応答はkernelのmodeset commit完了まで保留します。commit失敗時は
    旧modeへ戻して `failed`、5秒 (`MODE_SET_TIMEOUT`) を超えても応答しない場合は
    timeoutとして `failed` にして旧modeへ戻します。画面が壊れないことを優先します。
  - DRM backendはconnectorの全modeを `wl_output` へ広告します
    (`wlr-output-management-v1` の `set_mode` は広告済みmodeしか選べないため)。
- **physical output disable (D-2)** は backend 固有の処理が必要なため、
  `state.pending_output_toggles` へ queue してから backend が実行します。
  - `Test` は適用可否の検査だけなので `succeeded` になります (実際に物理切替する
    のは `Apply` の側)。
  - `Apply` の応答はbackendが切替を完了するまで保留します。成功で `succeeded`、
    失敗で `failed`、5秒 (`OUTPUT_TOGGLE_TIMEOUT`) を超えても応答しない場合は
    timeoutとして `failed` です。
  - headless/winit は software 相当 (Space の unmap/map ＋ `wl_output` global の
    破棄/再生成) で常に成功します。
  - DRM は **opt-in** (`NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1`) のときだけ connector を
    atomic commit で物理停止します (connector の `CRTC_ID=None`、CRTC の
    `ACTIVE=false`/`MODE_ID=0`、対象 plane の `FB_ID=0`/`CRTC_ID=0`)。opt-in無し・
    commit失敗・atomic非対応はいずれも `failed` です (誤ったsuccessは返しません)。
  - disable 済みの出力は head を retire せず `enabled(0)` で広告し続けます
    (再enableできるようにするため)。再enableすると `enabled(1)` へ戻り、
    `wl_output` global も復活します。
  - enable/disable と mode変更を同一configurationで重ねる指定は `failed`
    (順序とkernel commitの境界が衝突するため) になります。disable済み出力への
    mode/transform変更も `failed` です。
- **monitor transform 変更 (D-3)** も backend 固有の処理が必要なため、
  `state.pending_output_transforms` へ queue してから backend が実行します。
  - `Test` は適用可否の検査だけなので `succeeded` になります (実際に適用する
    のは `Apply` の側)。
  - `Apply` の応答はbackendが適用 (DRMのatomic commit) を完了するまで保留します。
    成功で `succeeded`、失敗で `failed`、5秒 (`OUTPUT_TRANSFORM_TIMEOUT`) を
    超えても応答しない場合は timeoutとして `failed` です。
  - headless/winit は software 相当 (出力の transform state を書き換えるだけ) で
    常に成功します。
  - DRM は **opt-in** (`NEXUS_DRM_HARDWARE_TRANSFORM=1`) のときだけ成功します。
    opt-in無し・commit失敗・atomic非対応はいずれも `failed` です (誤ったsuccessは
    返しません)。
  - transform変更と mode変更 / enable・disable の併用は `failed`
    (kernel commitの境界が衝突するため) になります。
  - 座標系: `wl_output.transform` は monitor transform、Wayland logical space は
    **post-transform** (`outputs::logical_size` / `Space::output_geometry` /
    `xdg_output.logical_size` はすべて回転後のサイズ)、scene (窓・layer・cursor) は
    display space、**overlay DOM は source space (mode.size) のまま**焼いて描画時に
    回転します。回転出力では HW cursor plane が画像を回転しないため、カーソルを
    scene へ焼きます。
  - hardware rotation は primary plane の `rotation` property を使い、**180度のみ**
    plane rotation (framebuffer寸法がmodeと一致する条件)、90/270度は renderer
    (software) 側の回転です。primary plane が `rotation` property を持たない場合は
    180度も renderer 側へ落とします (kernel は rotation を無視して commit する
    だけなので、そのままでは回転しないのに `succeeded` になります)。
    connector の `panel orientation` (immutable) から
    初期値を読む際には enum **名前** で対応付けます (kernel enum 値順の変化に耐える)。
- 未知のtransform enum
  は `invalid_transform` として拒否しますが、generated clientは未知enumを生成できな
  いため、この境界はraw-wire E2Eではなく単体テストで検証しています。

## マルチ出力・タッチ・ジェスチャ・セッション・XWayland

- `capabilities()` の `touch`: winitからのタッチイベントを座標下の面へ
  `wl_touch` として転送する (`down`/`motion`/`up`/`cancel`)。
- `multi-output` / `output-focus`: `Nexus.outputs()` に全出力と
  `active` (ポインタ直下 > アクティブ窓 > 先頭) を公開する。内蔵グリッドも
  出力ごとに独立して配置する。`active_output` はポインタ位置で切り替わる。
  IME候補windowのparent originはxdg toplevel/popup、layer-shell root/popup、
  subsurface親鎖からglobal logical座標へ解決します。
- `UiScene` lifecycle: live出力には起動時に正のunique `sceneId`を割り当てます。
  unplugでscene/DOM/textureを破棄し、そのsceneがglobal focus所持中ならglobal
  focusも解除します。replugでは同じ出力名でも新しいIDになります。resizeはIDを
  維持しますが、viewport変更でdocumentを差し替えるためscene-local DOM stateは
  破棄され、そのsceneがglobal focus所持中ならglobal focus/IMEも解除されます。
  DRM/headlessのhotplug・resize reconcileとscene registry同期は、後続input
  routingより前に完了します。Winitのresizeもevent dispatch中のscene再prepare
  结束后、後続inputへ新しいviewportを適用します。
- `transform` contract: Waylandへ広告する`wl_output.transform`は実際のmonitor
  transformであり、pointer/DOM/IME routingでも同じ値を使います。Winitの
  OpenGL Y反転補正はrenderer-onlyで、`output.current_transform() +
  Transform::Flipped180`として合成時にだけ適用します。この補正を広告する
  output transformへ混ぜません。overlay sceneはtransform前のmode物理サイズを
  canonical viewportとし、90/270度回転時はDOM hit-testとIME cursor矩形を
  同じ逆変換/順変換で扱います。
- `fractional-scale`: `NEXUS_SCALE` (0.5〜4.0) で出力scaleを設定し、winit入力の
  物理座標を論理座標へ変換する。`Nexus.outputs()` の `scale` に現れる。窓が
  載る出力に応じて `wp_fractional_scale_v1` の preferred scale を通知する
  (レイアウト更新時・オブジェクト生成時)。`Nexus.output()` は論理サイズを返す。
- `session-restore`: `NEXUS_SESSION_RESTORE=1` で有効。窓の起動argv
  (`/proc/pid/cmdline`)・appId・フラグを保存し、次回起動時に再実行する。
  窓の増減/フラグ変更は約1秒デバウンスで自動保存し、終了時にも保存する。
  `capabilities()` に `session-restore` が現れる。
- `xwayland`: `Xwayland` がPATHにあれば自動起動 (`NEXUS_NO_XWAYLAND=1` で無効)。
  X11クライアントは通常の窓 (`x11: true`) として `Nexus.windows()` に現れ、
  タイル/フォーカス/最小化/ワークスペース/`Nexus.close(id)` がそのまま使える。
  `title` はX11の `_NET_WM_NAME`、`appId` はWM_CLASS。`Nexus.spawn`/
  `apps.launch` で起動した子プロセスには `DISPLAY`/`XAUTHORITY` が渡され、
  `/api/xwayland` から外部からも取得できる。クリップボード/Primaryは双方向:
  Wayland側の選択はX11クライアントから読め、X11クライアントの選択はWayland
  (data_device / primary / data-control) から読める。
- `xwayland-hidpi`: X11 client space を **logical × scale** にする (mutter と同じ
  Model B)。client scale は `ceil(max 出力scale)` (最低1)。`NEXUS_XWAYLAND_HIDPI`
  で制御する:
  - `auto` (既定): 出力scaleが1より大きいときだけ有効。scale 1 では従来と
    完全に同じ挙動。
  - `on`: 常に有効 (scale 1 なら実効値は1で不変)。
  - `off`: 常に無効。client scale は1のまま (X11 client space = logical px)。

  起動時に Xwayland へ `-dpi 96×client_scale` を渡し、XSettings でも
  `Xft/DPI` (スケール済みDPI) / `Gdk/UnscaledDPI` (基準DPI=96) /
  `Gdk/WindowScalingFactor` (GTK3の描画倍率) を通知する。GNOME の
  gsd-xsettings と同じ組み合わせにしており、GTK3 が基準DPIと描画倍率を
  掛け合わせて実効DPIを決めるため、二重スケールにならない。出力scaleの変更
  (`wlr-output-management-v1`) にも追随し、既存X11窓は論理サイズ不変のまま
  再 configure される。実効値は `/api/xwayland` の `hidpi` / `clientScale` /
  `dpi` で観測できる。
- `backend-winit` / `backend-drm`: 使用バックエンド。DRMは `--features drm` +
  `NEXUS_BACKEND=drm` で選択 (現状は足場)。

## 汎用フック (`__nexus_hook`)

内部では `__nexus_on_<name>(...args)` を汎用に呼ぶ仕組み (`__nexus_hook`) を
土台として使う。`__nexus_on_style` / `__nexus_on_input` /
`__nexus_on_decoration` はこの経路で呼ばれる。
`__nexus_on_layout` / `__nexus_on_transition` は従来の専用経路
(`__nexus_request_*`) のまま。将来のフックは汎用経路 (`__nexus_hook`) に追加される。

## Nexus.configure({layout})

内蔵グリッド用の配置ポリシー (JS主導レイアウトは自前で解釈する)。

```js
Nexus.configure({ layout: { gap: 12, margin: 16, preset: "master" } });
```

| キー | 既定 | 説明 |
|---|---|---|
| `gap` | 8 | 間隔px (0-128) |
| `margin` | 0 | 出力余白px (0-512。最大化窓にも適用) |
| `preset` | `grid` | 内蔵配置: `grid` / `columns` / `rows` / `master` |

## セッション復元

`NEXUS_SESSION_RESTORE=1` のとき、終了時に窓の `appId`/`cmd`/WMフラグと
アクティブワークスペースをJSONへ保存し、次回起動時にコマンドを再起動して
フラグを再適用する。保存先は `NEXUS_SESSION_FILE`、既定は
`$XDG_STATE_HOME/nexus/session.json` (`~/.local/state/nexus/session.json`)。

- 条件は保存時の `appId` 完全一致。ユーザー設定のルールはセッションより後に
  適用されるため、設定側で上書きできる
- 再起動は起動argv (`/proc/pid/cmdline`) を保存して再実行する。
  旧形式 (`argv` 無し) は `cmd` をシェル風に分割して後方互換する
- 窓の増減・フラグ変更は約1秒デバウンスで自動保存し、終了時にも保存する
- 起動順は保存順。クライアント側の自己保存機構との併用を想定
- 既定は無効 (アプリの二重起動を避けるためオプトイン)

## HTTPブリッジ (`http://127.0.0.1:3939/`, `$NEXUS_BRIDGE_PORT`で変更可)

| メソッド | パス | 説明 |
|---|---|---|
| GET | `/api/windows` | `Nexus.windows()` と同内容 |
| GET | `/api/output` | `Nexus.output()` と同内容 |
| GET | `/api/outputs` | `Nexus.outputs()` と同内容 |
| GET | `/api/version` | `{api, compositor}` |
| GET | `/api/state` | 状態スナップショット `{appliedSeq,js,configPath,configWatch,workspace,windows,hiddenWindows,keybinds,keyboard,activeWindow,uiScenes,decorations,overlaySources,overlayIme,theme}` |
| GET | `/api/config` | 現在の設定スナップショット (`render/grid/layout/window/input/wm/keybinds/windowRules`。ルールは件数のみ) |
| GET | `/api/xwayland` | XWayland状態 (`{running,display,displayString,xauthority,hidpi,clientScale,dpi}`)。外部ランチャーが `DISPLAY`/`XAUTHORITY` を再利用できる。`hidpi` は `NEXUS_XWAYLAND_HIDPI` の実効ポリシー (`auto`/`on`/`off`)、`clientScale` は X11 client space の倍率 (logical × scale)、`dpi` は X11 screen の DPI (96 × clientScale) |
| GET | `/api/errors` | JS例外リングバッファ (`{errors:[{ts,message}],count,current:[{ts,message}]}`)。`current` は現在の設定エラー |
| GET | `/api/capabilities` | 機能一覧 |
| GET | `/api/apps` | `Nexus.apps.list()` と同内容 |
| GET | `/api/theme` | `Nexus.theme.get()` と同内容 (`{global,perOutput}`) |
| GET | `/api/tiles` | タイル定義一覧 `{items:[{id,output,html,rect,input,z}],count,maxTilesPerOutput}` |
| GET | `/api/stats/cpu` | `{usage,total,idle}` |
| GET | `/api/stats/memory` | `{totalKb,availKb}` |
| GET | `/api/stats/battery` | `{present,capacity,status,ac}` |
| GET | `/api/stats/network` | `{wifi,connected,interface,signal,wired,online}` |
| GET | `/api/stats/frame` | フレーム統計 `{frames_total,frames_skipped,last_frame_ms,fps,textures,windows,commits,session_locked,session_lock_confirmed,session_lock_fallback_outputs,layer_surfaces,damage_full,damage_rects,damage_area,scene_cache_hits,scene_cache_misses}` |
| GET | `/api/ime` | IME状態 `{available,protocols,keyboard_grabbed,popups,focused_window}` |
| GET | `/api/layers` | layer-shell面 `[{namespace,layer,x,y,w,h,exclusive_zone,anchor,margin,keyboard}]` |
| GET | `/events` | SSEで `window-opened/closed/updated` を生配信 |
| GET | `/ui/<path>` | アクティブテンプレートの `ui/` と `_shared/` の静的配信 |
| POST | `/api/spawn` `{"cmd"}` | 起動 |
| POST | `/api/focus` `{"id"}` | フォーカス |
| POST | `/api/close` `{}` / `{"id"}` | 操作対象 / 指定IDを閉じる |
| POST | `/api/relayout` `{}` | 再レイアウト要求 |
| POST | `/api/marks` `[...]` | `Nexus.setMarks` 相当 |
| GET | `/api/marks` | 最後に適用したMarks表 (デバッグ用) |
| POST | `/api/emit` `{"name"}` | キー疑似発火 (`emit:<name>`相当。e2e・デバッグ用) |
| POST | `/api/configure` `{...}` | `Nexus.configure` 相当 |
| POST | `/api/launch` `{"id"}` | アプリID指定起動 |
| POST | `/api/keybinds` `[...]` | `Nexus.setKeybinds` 相当 |
| POST | `/api/input` `{"type":...}` | 疑似入力 (`key`/`pointer-*`/`gesture-swipe-*`/`gesture-pinch-*`/`gesture-hold-*`)。`__nexus_on_input` と最小WM挙動、ジェスチャは `PointerHandle` へも配送。`pointer-motion` に `forward:true` を付けるとclientへ配送する実入力相当の経路を使う。`forward` は「protocol client へも流すか」だけを制御し、compositor 内部の状態 (scene の hover、装飾の hovered フラグ) は forward 無しでも実入力と同じ条件で更新される。`relative:true` + `dx`/`dy` はrelative motion、既定の `x`/`y` はabsolute motionで、absolute入力由来deltaもrelative-pointer eventとして検証できる (テスト・自動化用) |
| POST | `/api/hit-test` `{"x","y"}` | `Nexus.hitTest` 相当 |
| POST | `/api/overlay` `{"html"}` | `Nexus.setOverlay` 相当 |
| POST | `/api/overlay-for` `{"output","html"}` | `Nexus.setOverlayFor` 相当 (`html` 空文字で解除) |
| POST | `/api/theme` `{...patch}` | `Nexus.setTheme` 相当 (bodyはpatch本体) |
| POST | `/api/theme-for` `{"output","theme":{...}}` | `Nexus.setThemeFor` 相当 (`theme` 空オブジェクトで解除) |
| POST | `/api/tile` `{"id","spec"}` | `Nexus.setTile` 相当 (`spec` null で削除) |
| POST | `/api/tile-for` `{"output","id","spec"}` | `Nexus.setTileFor` 相当 (`spec` null で出力専用定義を解除) |
| POST | `/api/window/flags` `{"id",...}` | `Nexus.setWindowFlags` 相当 |
| POST | `/api/window/rules` `[...]` | `Nexus.setWindowRules` 相当 (不正は400) |
| POST | `/api/rules` `{...}` / `[...]` | 外部ホスト由来の window rule を追記 (設定ルールは上書きしない。不正は400) |
| DELETE | `/api/rules` `{}` | 外部ホスト由来の window rule を解除 |
| POST | `/api/workspace` `{"index"}` | `Nexus.setWorkspace` 相当 |
| POST | `/api/errors/clear` `{}` | 例外リング (履歴と現在の設定エラー) を空にする |
| POST | `/api/eval` `{"code"}` | JS式を評価して `{ok,result}` を返す (デバッグ用。下記参照) |
| POST | `/api/config/validate` `{configure?,inputPolicy?,inputCapture?,keybinds?,windowRules?,windowFlags?,workspace?}` | 状態を変更せず設定の形を検査。`{ok,errors[]}` |

`/api/state`のUI診断は、scene-local stateとregistry-wide recipientを分けて
観測できます。

- `uiScenes[]`: `output`, `sceneId`, `layer`, `decoration`, `focused`, `hovered`,
  `wantsKeyboard`, `hasDocument`, `animating`, `viewport {width,height,scale}`,
  `focusedTextLen`, `images[]`。`focusedTextLen`は focused textのUTF-8 byte長で、
  入力本文は公開しません。`viewport`はoverlayのcanonical physical viewportと
  fractional scaleです (layer sceneではlayerの矩形、窓装飾sceneでは
  「窓 + inset*2」の矩形)。
  `images[]` はsceneが読み込んだ画像 (`url`/`kind`/`width`/`height`、
  `kind` は `raster`/`svg`/`error`/`loading`)。
- `overlayIme.active`: overlay IME recipientがあるかどうか。
- `overlayIme.target`: 現在の `{sceneId,generation}` target。
- `overlayIme.client`: internal text-input clientの
  `wantActive`/`entered`/`enabled`/`composing`/`commitSerial`と、
  client側target/pending target。
- `overlayIme.server`: server-side text-input focusの
  `focus` (`none`/`overlay`/`other`)とactive text-input objectの
  `activeTextInput` (`none`/`overlay`/`other`)。
- `overlaySources`: overlayのsource policy。`global` は全出力共通HTMLの有無、
  `perOutput` は出力名ごとの専用HTMLを持つ出力名一覧 (detach済み出力の
  entryも残ります)。
- `layerSources`: 出力別layerのsource policy。`global` はglobal layerのid一覧、
  `perOutput` は出力名 → 専用layerのid一覧、`outputs[]` は出力ごとの有効layer
  (`id`/`anchor`/`size`/`input`/`z`)。detach済み出力のentryも残ります。
- `tileSources`: カスタムタイル (E-1c) のsource policy。`global` はglobal
  タイルのid一覧、`perOutput` は出力名 → 専用タイルのid一覧、`outputs[]` は
  出力ごとの有効タイル (`id`/`rect`/`input`/`z`)。detach済み出力のentryも残ります。
- `uiScenes[].layer`: overlay sceneなら `null`、layer sceneならそのlayerのid。
- `uiScenes[].decoration`: overlay / layer sceneなら `null`、窓装飾 sceneなら
  対象windowのid。
- `uiScenes[].tile`: overlay / layer / 窓装飾 sceneなら `null`、タイル sceneなら
  対象タイルのid。
- `decorations[]`: 解決済みの窓装飾定義 (`window`/`inset`/`input`/`htmlLength`)。
  `__nexus_on_decoration` の戻り値をキャッシュした状態。窓が無くなれば
  entryも消える。
- `assetCache`: プロセス共有の画像アセットLRUキャッシュの統計。
  `entries`/`bytes`/`hits`/`misses`/`evictions`/`rejectedLarge`/`rejectedPixels`
  と、上限値 (`maxBytes`/`maxEntries`/`maxFileBytes`/`maxPixels`)。

focused inputの削除・disable、overlay disable、source/viewport差し替え、
unplugのcleanupをAPIから確認できます。

`/api/configure`・`/api/keybinds`・`/api/window/flags`・`/api/window/rules`
も適用前に同じ規則で検証し、不正な入力は `400 {ok:false,errors[]}` を返す。`/api/close` は
`id` 省略時のみアクティブ窓を閉じ、不正な `id` は400。

`POST /api/configure` の body は `Nexus.configure(obj)` と同じ形
(`{"notifications":{"zoneHint":false}}` など)。検証で受け付けられるキーは
`cursor` / `overlay` / `animations` / `effects` / `layout` / `grid` / `window` /
`keyboard` / `input` / `notifications` / `theme`。未知のキーは
`400 {ok:false,errors[]}` になる (タイポ検出のため、`JS API` 側では
前方互換のため無視される)。

### JS API と HTTP API の入力契約 (parity)

同じJSONを whichever の経路で送っても、**受け付けるキーは同じ**です。
受理キーの正本は Rust 側の型定義 (`src/schema.rs` の `json_schema!`) で、
検証 (`/api/config/validate`, `POST /api/*`) はその表だけを参照します。
「実装が動くキーなのに HTTP では 400」になる drift は構造的に起きません
(実際に `layout.preset` と `keybinds[].when` で发生过했고、固定済みです)。

経路ごとの違いは次の2点だけ:

| | 未知キー | 型不正 |
|---|---|---|
| HTTP (`POST /api/configure` 等) | `400 {ok:false,errors[]}` | `400` |
| JS (`Nexus.configure` 等) | 無視 (前方互換) ＋ **警告ログ** | 設定全体を適用せず無視 (警告ログ) |

- JS 経路でも未知キーはログに `configure: <ctx>.<key>: unknown key (ignored on the JS path)`
  と出ます。設定ファイルのタイポに気づけます。
- 適用前に形だけ確かめたい場合は `POST /api/config/validate` を使います
  (状態は変更しません)。


127.0.0.1のみ。`/api/*` と `/events` は読み取りも含めてトークン必須
(`X-Nexus-Token` / `Authorization: Bearer`。`?token=` は不可)。
読み取り系GETと `/events` はCookie (`nexus_token`) も使える (EventSource用)。
`/ui/<path>` の静的配信はトークン不要。unix socketは親ディレクトリが本人専用
(0700相当) ならファイル権限で認証しトークン省略可。トークンは起動時に
`$XDG_RUNTIME_DIR/nexus-bridge-token` (0600) に書かれ、ブラウザにはURLフラグメント
`#token=...` で渡す。`NEXUS_BRIDGE_INSECURE=1` は開発専用の認証無効化。
ヘッダは各行8KiB・合計64KiB、本文は1MiBまで (超過413)。
SSEは同時16接続まで (超過503)。乱数源異常でトークンを生成できない場合は
TCPを起動しない (fail closed)。

`/api/eval` はビルド種別に関わらず既定で無効。`NEXUS_ALLOW_EVAL=1` のときのみ
有効。`Nexus.*` と同じ権限で動くため、本番では有効化しないこと。実行は2秒で
打ち切り、結果は1MiBまで。

設定ファイルは既定で内容ハッシュを監視され、変更から約0.4〜0.8秒後に
自動リロードされる (同一mtime・同サイズの編集も検出)。無効化は
`NEXUS_CONFIG_WATCH=0`。

### damage (変化領域) について

`/api/stats/frame` の `scene_cache_hits`/`scene_cache_misses` はシーン要素キャッシュの
再利用/再構築回数。`damage_full`/`damage_rects`/`damage_area` は直前フレームの
変化領域の推定値。ウィンドウ内容の commit・窓数変化・アニメーション中は
`damage_full=true`、ポインタ移動のみなら `false` で概算矩形数を返す。
`session_locked` はpendingを含むlock active、`session_lock_confirmed` は`locked`
event送出済み、`session_lock_fallback_outputs` はopaque black fallbackを使う出力数
を示します。

winit バックエンドのスワップチェーンはフレームバッファ内容を保持しないため、
コンポジタ自身の描画は常に全面 clear + 全面 draw + 全面 submit のままで、
部分再描画は行わない (DRM バックエンド移行後に部分 damage submit を実装予定)。
screencopy も同じ理由で、ウィンドウサーフェスから直接読み出さずオフスクリーン
テクスチャへ一度描画してからコピーする。

## 制約事項

- DOMなし (`document` は存在しない。サンプルJSはガード付き)
- `fetch`/`setTimeout`/`setInterval` なし (V8単体のdeno_core。`Nexus.sleep` / `Nexus.setInterval` を使う)
- `Nexus.*` の操作系はPromise、参照系 (`windows()`/`output()`) は同期スナップショット
  (stale-while-revalidate)
