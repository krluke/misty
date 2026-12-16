# Nexus.ui — 共通UI部品

`ui.js` は HTML 文字列を生成する小さな部品集です。テンプレート側の
アセットであり、compositor コアには同梱されません。

- 使うテンプレートの設定JSが読み込む (例: `//@nexus-import` または `/ui/ui.js` の配信を利用)
- ブラウザプレビュー (`demo.html` が `mock-nexus.js` の後に読み込む)

生成するHTMLは内蔵レンダラのサブセット
(`div/span/p/button`、flex/block、限定的CSS) に収まる範囲です。

## 使う

```js
const { col, row, text, button, panel, bar, menu, spacer, progress } = Nexus.ui;

Nexus.setOverlay(
  col([
    bar({ left: [text("⬢")], center: [text("My UI")], right: [text("12:34", { color: Nexus.ui.theme.dim })] }),
    panel([
      text("Hello", { fontSize: Nexus.ui.theme.fontLg }),
      row([button("OK"), button("Cancel", { background: Nexus.ui.theme.danger })]),
      progress(0.6),
    ]),
  ]),
);
```

## API

| 関数 | 説明 |
|---|---|
| `Nexus.ui.theme` | 色/余白/角丸/文字サイズの共通トークン (変更可) |
| `Nexus.ui.style(obj)` | JSオブジェクト→インラインstyle文字列 (camelCase, 数値はpx) |
| `Nexus.ui.escape(s)` | HTMLエスケープ |
| `Nexus.ui.col(children, opts?)` | 縦flex |
| `Nexus.ui.row(children, opts?)` | 横flex (既定 `align-items:center`) |
| `Nexus.ui.text(s, opts?)` | span |
| `Nexus.ui.button(label, opts?)` | ボタン |
| `Nexus.ui.panel(children, opts?)` | カード/パネル |
| `Nexus.ui.bar({left,center,right}, opts?)` | 3分割バー |
| `Nexus.ui.menu(items, { selected })` | 縦メニュー (選択ハイライト) |
| `Nexus.ui.spacer(opts?)` | 伸縮スペーサ |
| `Nexus.ui.progress(value, opts?)` | プログレスバー (0..1) |
| `Nexus.ui.store(initial)` | 購読式の最小状態ストア (`get`/`set`/`subscribe`) |
| `Nexus.ui.mount(store, render)` | store変更時に `Nexus.setOverlay(render(state))` を呼ぶ |

`opts` は `Nexus.ui.style` に渡すスタイル (camelCase) をそのまま受け付けます。

## テーマ

```js
Object.assign(Nexus.ui.theme, { accent: "#2e7d32", radius: 8, gap: 10 });
```

## プレビュー

`templates/_shared/ui/demo.html` をブラウザで開くと、内蔵レンダラ向けHTMLを
そのまま確認できます (`firefox templates/_shared/ui/demo.html`)。
