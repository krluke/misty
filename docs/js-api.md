# Nexus JS API Reference

compositor設定ファイル (`$NEXUS_CONFIG` > `./nexus.js` > `~/.config/nexus/compositor.js`)
から使えるAPI。すべて同期op経由 (非同期は `Nexus.sleep` のみ)。

起動時に `src/boot.js` が `globalThis.Nexus` を定義し、次に設定ファイルを実行する。
設定ファイルは `Nexus.on(...)` 購読・`__nexus_on_layout` 定義・各種設定呼び出しを行う場所。

## Nexus.spawn(cmd: string) -> bool

クライアントを起動する (`WAYLAND_DISPLAY` 付きでfork)。成否ではなく受付のみ返す。

```js
Nexus.spawn("foot");
```

## Nexus.windows() -> [{id,x,y,w,h,active,title,appId,pid,cmd}]

直近スナップショットの配列。`x/y/w/h` は論理座標・サイズ。
`title`/`appId` はxdg-shell由来 (未設定時は空文字)。
`pid` はWaylandクライアントのプロセスID (取得失敗時0)、
`cmd` は `/proc/pid/exe` の basename (失敗時空文字)。

## Nexus.output() -> {w,h}

出力の論理サイズ。

## Nexus.closeActive() -> bool / Nexus.focus(id) -> bool

操作対象ウィンドウを閉じる / ID指定でフォーカス (activate+raise+キーボードフォーカス)。
受付のみ返し、対象不在時は無視される。

## Nexus.on(type, cb)

イベント購読。`type` 一覧:

| type | payload | 発火条件 |
|---|---|---|
| `window-opened` | `{id,title,appId,pid,cmd}` | toplevel生成時 (title等は空の場合あり) |
| `window-updated` | `{id,title,appId}` | title/app_id確定・変更時 |
| `window-closed` | `{id}` | toplevel破棄時 |
| `bridge-ready` | `{}` | HTTPブリッジ初回スナップショット到着時 (ブラウザ用) |

ハンドラ例外はログ化して継続する。

## Nexus.log(msg) / console.log / console.error

compositorのログに出力する (`[js]` 付き)。

## Nexus.sleep(ms) -> Promise

非同期タイマ。`await Nexus.sleep(100)` の形で使う。
compositorは2ms予算でイベントループを駆動するため、compositorを止めない。

## Nexus.configure(obj)

描画機能トグル。省略時は現状維持、未知キーは無視 (将来互換)。

```js
Nexus.configure({ cursor: false });  // クライアントカーソル非描画
Nexus.configure({ overlay: false }); // HTMLオーバーレイ非描画
```

| キー | 既定 | 説明 |
|---|---|---|
| `cursor` | true | クライアントカーソル面を描画 |
| `overlay` | true | 内蔵HTMLオーバーレイを描画 |

## Nexus.setOverlay(html)

オーバーレイHTML差し替え。空文字で内蔵既定に戻す。
内蔵レンダラの対応サブセット: div/span/p/button/h1-h4、
display(flex/block/none)、flex-direction、justify-content、align-items、
gap、padding、margin、width/height(px/%)、background(-color)、color、
font-size、border-radius、flex-grow。

## Nexus.setKeybinds(table)

宣言的キーバインド表の登録。空配列でRust内蔵既定に戻る。
設定例は `samples/configs/keybinds-example.js` 参照。

```js
Nexus.setKeybinds([
  { mods: ["logo"], code: 28, action: "spawn:foot" },
  { mods: ["ctrl", "alt"], code: 36, action: "spawn:alacritty" },
  { mods: ["logo"], code: 24, action: "close" },
]);
```

- `mods`: `logo`/`super`/`mod`、`ctrl`/`control`、`alt`、`shift` の配列。
  列挙分が全て押下で発火 (余分は許容)。XKBコードは押下時の
  `hotkey candidate: code=N` ログで実測できる
- `action`: `spawn:<cmd>` / `close` / `focus-next` / `focus-prev` /
  `reload` / `quit`
- 不正エントリは警告して捨てる。表が空でない間はRust内蔵表は使われない
  (Esc終了は安全のため常時有効)

## __nexus_on_layout(windows, output) -> [{id,x,y,w,h}] | null

設定がこの関数を定義するとレイアウト計算を担当する。
引数は `[{id}]` と `{w,h}`。返値は配置配列。不正・例外・未定義時は
Rust内蔵グリッドにフォールバックする。

```js
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};
```

## HTTPブリッジ (`http://127.0.0.1:3939/`, `$NEXUS_BRIDGE_PORT`で変更可)

| メソッド | パス | 説明 |
|---|---|---|
| GET | `/api/windows` | `Nexus.windows()` と同内容 |
| GET | `/api/output` | `Nexus.output()` と同内容 |
| GET | `/events` | SSEで `window-opened/closed/updated` を生配信 |
| GET | `/ui/<path>` | `./samples/` 以下の静的配信 |
| POST | `/api/spawn` `{"cmd"}` | 起動 |
| POST | `/api/focus` `{"id"}` | フォーカス |
| POST | `/api/close` `{}` | 操作対象を閉じる |
| POST | `/api/configure` `{...}` | `Nexus.configure` 相当 |

127.0.0.1のみ・認証なし (ローカル開発用)。

## 制約事項

- DOMなし (`document` は存在しない。サンプルJSはガード付き)
- `fetch`/`setTimeout` なし (V8単体のdeno_core。`Nexus.sleep` を使う)
- opは全て同期的 (asyncはsleepのみ)
- `Nexus.windows()` は直近スナップショット (stale-while-revalidate)
