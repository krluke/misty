# リリースチャネルと回帰の bisect 手順

回帰 (ある commit から壊れた) を最短で原因 commit へ絞り込むための手順と
補助スクリプト。対象はコア Repository (`Compositor`) のソース回帰。

## 1. リリースチャネル

| チャネル | トリガ | 内容 |
|---|---|---|
| release tag | `vX.Y.Z` の annotated tag (例: `v0.1.0`) | 安定版。`CHANGELOG.md` の該当節が契約。`nix run github:krluke/Compositor` は既定で main を使うため、固定する場合は `github:krluke/Compositor/vX.Y.Z` を指定する |
| nightly | 毎日 03:00 UTC (`.github/workflows/nightly.yml`、`workflow_dispatch` でも手動実行可) | main 先端の release build (default / `--features drm`) を 2 種類ビルドし、artifact として 7 日保存する。失敗は main のビルド回帰として扱う |
| CI (push / PR) | `.github/workflows/ci.yml` | fmt / clippy (default + drm) / test (default + drm) / headless smoke / e2e |

nightly のバイナリは GitHub Actions の artifact (`nexus-nightly-default` /
`nexus-nightly-drm`) から取得できる。artifact は実行環境の Nix/glibc に
依存するため、別環境での検証には同一 nixpkgs の `nix develop` を使うか、
release tag からビルドし直す。

## 2. 回帰の切り分け (最初の 10 分)

1. **どのテストが落ちるかを固定する**。例:
   - unit: `nix develop --command cargo test --locked <name>`
   - headless smoke: `nix develop --command ./scripts/headless-smoke.sh`
   - e2e の一部分: `nix develop --command ./tests/e2e.sh` の `== <section> ==`
   - 個別 protocol: `nix develop --command cargo test --locked --features drm <name>`
2. **正常な基点 (good) を決める**。最新の release tag (`git describe --tags --abbrev=0`)、
   または「先週の nightly で動いていた commit」。
3. **bisect を実行する**:

```sh
# 既定: good = 最新タグ、bad = HEAD、cmd = cargo test --locked --quiet
scripts/bisect.sh

# 判定コマンドを明示する (非0 = 壊れている)
scripts/bisect.sh --good v0.1.0 --bad HEAD \
    --cmd 'nix develop --command ./scripts/headless-smoke.sh'

# e2e の場合は各 commit で build し直す必要がある
scripts/bisect.sh --good v0.1.0 --bad HEAD \
    --cmd 'nix develop --command bash -c "cargo build --locked --features drm --quiet && ./tests/e2e.sh >/tmp/bisect-e2e.log 2>&1"'
```

- スクリプトは作業ツリーの tracked file が dirty なら拒否する (未コミット変更を
  持ち込むと bisect の意味が失われるため)。`git stash` / commit してから実行する。
- 終了時に `git bisect reset` で元のブランチ・HEAD へ復帰し、最初の壊れた commit を
  `first bad commit: <sha>` と 1 行サマリで表示する。
- 判定コマンドが 0 を返せば good、非0 なら bad。テストが環境依存で
  skip する場合は「skip を成功とみなさない」ようコマンド側で終了コードを判定する。
- コマンド実行に失敗して bisect が verdict に到達しなかった場合は非0で終了し、
  `git bisect reset` で復帰する。

### 2.1 補助スクリプト自身の自己テスト

`scripts/bisect.sh --self-test` は一時 git リポジトリを作り、good/bad の中間にある
最初の bad commit を正しく報告し、終了後に HEAD と worktree が復元されることを
検証する。CI (`bisect helper self-test`) と `scripts/check.sh` で毎回実行する。

## 3. 10 分で終わらせるためのコツ

- **ビルド時間を短縮する**: unit / headless smoke は incremental build のまま。
  e2e を回す場合は `bisect.sh` のコマンド内で `cargo build --locked --features drm --quiet`
  を1回にまとめ、`tests/e2e.sh` の全セクションではなく該当セクションだけを回す
  スクリプトを用意すると 1 step あたりの時間を抑えられる。
- **判定を最初に固定する**: 同じテストが flaky に落ちる場合は bisect の前に
  単独で 3 回実行して再現性を確認する。e2e の session-lock 系は並行 build で
  flaky になるため、必ず単独で実行する。
- **範囲を絞る**: 対象が layer-shell / popup / IME など protocol 単位なら、
  該当する unit テストと `tests/e2e.sh` のセクション名で判定を絞ると
  1 step が数秒で終わる。
- **記録**: bisect 結果の commit、判定コマンド、`CHANGELOG.md` の `Unreleased` への
  起票、修正 commit の logical 分離 (原則 §1.9) を残す。

## 4. 実機でだけ再現する回帰

実機 (DRM/入力) 固有の回帰は `scripts/device-verify/` の計測スクリプトを判定
コマンドに使う (release build が必要):

```sh
scripts/bisect.sh --good v0.1.0 --bad HEAD \
    --cmd 'nix develop --command bash -c "cargo build --locked --release --features drm --quiet && NEXUS_DRM_SMOKE_BIN=target/release/nexus-compositor ./scripts/drm-smoke.sh"'
```

実機の TTY/seat を占有するため、desktop session 上では実行せず、TTY ログイン
セッション等で実行する。
