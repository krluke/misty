# テンプレート (Templates)

Nexus Compositor は「Compositor は最小限」に保ち、見た目・操作・ワークフローを
**設定JS (テンプレート)** で表現します。`templates/<name>/config.js` がその単位で、
ログイン画面から選んだり、`--template` で切り替えたりできます。

## 構造

```
templates/
  atlas/            # 既定テンプレート (ゲームメニュー風ワークスペース)
    config.js
    README.md
    ui/             # 任意: `/ui/` で配信される資産 (ブラウザUI用)
  standard/         # 最小タイリング + 外部ランチャー
    config.js
    README.md
  _shared/          # 全テンプレート共有 (taskbar/launcher, nexus-bridge.js 等)
examples/           # 機能単位のサンプル (テンプレートではない)
```

- `config.js` がエントリ。実行時は V8 上でトップレベルから評価されます。
- `ui/` は `GET /ui/<path>` で配信されます (`_shared/` がフォールバック)。
- `README.md` は人間向けの説明 (任意)。

## 選ぶ

```sh
nexus-compositor --template atlas         # CLI
NEXUS_TEMPLATE=standard nexus-compositor  # 環境変数
NEXUS_CONFIG=examples/grid.js nexus-compositor  # 任意ファイル (最優先)
```

NixOS (`programs.nexus`) では `templates = [ "atlas" "standard" ]` を設定すると、
テンプレートごとの `.desktop` が `services.displayManager.sessionPackages` に
追加され、**ログイン画面 (Ly/greetd 等) で選べます**。

利用可能な一覧は `GET /api/templates` で取得できます。

## 解決順

1. `$NEXUS_CONFIG` (ファイル。存在しなければフォールバックしない)
2. `$NEXUS_TEMPLATE` (既定 `atlas`)
3. `./nexus.js` (自分所有・group/other 書込不可のときのみ)
4. `~/.config/nexus/compositor.js`
5. `./templates/atlas/config.js` (開発時)
6. バイナリ内蔵の Atlas

テンプレート名は次の探索ルートから解決します (先勝ち):

1. `$NEXUS_TEMPLATE_DIR` (コロン区切りで複数可)
2. `./templates`
3. `$XDG_CONFIG_HOME/nexus/templates` (無ければ `~/.config/nexus/templates`)
4. `/usr/share/nexus/templates`
5. `/run/current-system/sw/share/nexus/templates` (NixOS)

## 作る

1. `templates/<name>/` を作り、`config.js` を置く。
2. `Nexus.*` API で配置 (`__nexus_on_layout`)・見た目 (`Nexus.configure`)・
   キーバインド (`Nexus.setKeybinds`)・HTML オーバーレイ (`Nexus.setOverlay`) を記述。
   API は [`docs/js-api.md`](../docs/js-api.md) を参照。
3. ブラウザUIを使うなら `ui/` に置き、`/ui/...` で参照する。
   共有資産は `templates/_shared/` を参照 (`/ui/taskbar/taskbar.html` 等)。

### 注意

- 内蔵HTMLレンダラ (`src/webui.rs`) は **HTML/CSS のサブセット**で、画像や
  ネットワーク読み込みは行いません。オーバーレイはインラインHTML/Canvasで表現します。
- `/ui/` の資産はブラウザUI (`templates/_shared/taskbar` 等) 用です。
- 設定が例外で失敗しても Compositor はフォールバックし、動作を継続します。

## コミュニティへの配布

- テンプレートは 1 ディレクトリで完結します。配布はディレクトリを
  `~/.config/nexus/templates/<name>/` か、`NEXUS_TEMPLATE_DIR` の指す場所へ
  置くだけです。
- 追加のランタイム依存を持たせないでください (JS と `/ui/` の静的資産のみ)。
