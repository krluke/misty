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

- `config.js` … テンプレート本体 (配置・見た目・キーバインド・オーバーレイ)
- `template.json` … 名前・説明などのメタ情報 (`/api/templates` が返す)
- `ui/` … ブラウザUI用の静的資産を置くと `/ui/...` で配信されます (任意)

API は [`docs/js-api.md`](../../docs/js-api.md)、書き方は
[`docs/templates.md`](../../docs/templates.md) を参照してください。
