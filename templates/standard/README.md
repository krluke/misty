# Standard (最小構成)

`standard` は「Compositor は窓をタイル配置し、キーを流すだけ」という最小方針の
テンプレートです。ランチャー等は外部クライアントに委譲します (バーは搭載しません)。

## 起動

```bash
NEXUS_TEMPLATE=standard cargo run
# または
nexus-compositor --template standard
```

## キーバインド (実機 Super 運用)

| キー | 動作 |
|---|---|
| Super+Enter | 端末 (foot) を起動 |
| Super+D | ランチャー (wofi `--show drun`) を起動 |
| Super+Q | アクティブ窓を閉じる |
| Super+H/J/K/L | フォーカス移動 |
| Super+R | 設定リロード |
| Super+Shift+Q | 終了 |

ネスト実行 (親コンポジタ上) では Super を親に横取りされるため、`config.js` の
`mods` を `["ctrl","alt"]` に置き換えて試してください。

## 関連

- 既定テンプレートは標準でもある `standard` 自身です。`NEXUS_TEMPLATE` 未指定時は
  `standard` が選ばれます。
- 別テンプレートの例: [`templates/atlas`](../atlas/README.md)。
- 書き方と探索順は [`docs/templates.md`](../../docs/templates.md)。
