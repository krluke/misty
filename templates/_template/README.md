# {{displayName}}

Nexus Compositor のテンプレート雛形から生成されました。

## 起動

```bash
NEXUS_TEMPLATE={{name}} cargo run
# または
nexus-compositor --template {{name}}
```

NixOS (`programs.nexus.templates`) に `"{{name}}"` を追加すると、ログイン画面
(Ly/greetd) に **Nexus ({{displayName}})** として並びます。

## 編集

- `ui/index.html` … **UI本体 (見た目)**。Blitz が本物のHTML/CSSで描画します。
  同じ `ui/` に `*.css` や画像を置き、`<img src="/ui/x.png">` 等で参照できます。
- `config.js` … **挙動** (配置・キーバインド・`Nexus.*`)。
- `template.json` … 名前・説明などのメタ情報 (`/api/templates` が返す)。

API は [`docs/js-api.md`](../../docs/js-api.md)、HTML/CSS の使い方は
[`docs/html-css.md`](../../docs/html-css.md)、書き方は
[`docs/templates.md`](../../docs/templates.md) を参照してください。
