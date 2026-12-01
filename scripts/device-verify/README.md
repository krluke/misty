# 実機計測スクリプト

DRM 実機 (2画面) で **客観的に** 判定できる項目を計測する補助ツール群。
「目視でしか確認できない」項目 (物理ポインタのクリック・hover、HDMI ケーブルの
抜挿) はここに含めず、`docs/two-screen-check.md` のユーザー実施チェックに
残す。

すべてのスクリプトは read-only である (compositor の状態を変更しない。
DOM を書き換える `layer-dom-check.sh` / `deco-dom-check.sh` だけは、
検証用の config が持つテキストを推移させ、途中で元に戻す)。

## 前提

- compositor が DRM backend で起動済み (`--features drm` の release build)
- bridge token が有効 (`NEXUS_TOKEN` / `NEXUS_BASE` で上書きできる)
- `grim` と `python3` が使える
- `XDG_RUNTIME_DIR` / `WAYLAND_DISPLAY` が実機の compositor を向いている

```bash
export NEXUS_TOKEN=nexus-ime-test-87efd17
export NEXUS_BASE=http://127.0.0.1:3940
export XDG_RUNTIME_DIR=/run/user/1000
export WAYLAND_DISPLAY=wayland-nexus-0
```

## 各スクリプト

| スクリプト | 内容 | 判定 |
|---|---|---|
| `flicker-check.sh` | busy client 窓で背景色 (clear color) パッチを検出 | clear ピクセル **0** なら点滅なし |
| `ppm-seq-diff.py` | 連続フレームの差分を汇总 | 差分が **client の文字領域だけ** に限定される |
| `clear-patch.py` | 矩形内の clear 色ピクセル数を modal/max で報告 | spike が無いこと |
| `ppm-diff.py` | 2フレームの差分領域と bbox | 期待矩形だけが変わること |
| `ring-geometry.py` / `ring-geometry.sh` | ring 帯の内外端を走査 | ring 内端 = 窓縁 (隙間 0)、ring 間に背景帯 |
| `layer-dom-check.sh` | layer scene の DOM 反映を両出力で検証 | global = 両出力一致 / output指定 = その出力のみ |
| `bar-state.py` | BAR 右端 (`#deco-state`) の描画ピクセルを数える | 両出力で同じ bbox |
| `deco-dom-check.sh` | 装飾 scene の DOM 反映を窓単位で検証 | 対象窓だけ変化、他窓は 0px、復元も完全一致 |

`deco-dom-check.sh` は基準キャプチャを「2枚連続が一致するまで」(ring の focus
色の遷移アニメーションを待つ) 撮る。安定前に測ると色遷移を DOM 反映の差分と
誤判定する。
| `sigterm-measure.sh` | SIGTERM → 終了までの時間 | 10秒未満 (graceful 終了) |

## 使い方

```bash
# 点滅 (部分damageフレーム中の背景色透過)
bash scripts/device-verify/flicker-check.sh /tmp/opencode/flicker-run 24

# ring 幾何
bash scripts/device-verify/ring-geometry.sh /tmp/opencode/ring-geo

# layer / 装飾の DOM 反映
bash scripts/device-verify/layer-dom-check.sh
bash scripts/device-verify/deco-dom-check.sh

# SIGTERM 停止時間 (compositor を停止する点に注意)
bash scripts/device-verify/sigterm-measure.sh
```

## screencopy の制約

`grim` 等の screencopy は compositor に「全画面damageで描画せよ」と強制する
(`render_drm_frame` の `needs_capture=true` → `damage=vec![full]`)。全画面
damage の場合だけ出力絶対damageと dest-relative damage が同一の描画結果に
なるため、**スクリーンショットだけ比較しても点滅の差分は原理的に検出
できない**。

実機での点滅判定は「部分damageが起きている状態での目視」が正であり、
上のスクリプトは背景色が透けていないことの補助に留まる。回帰は
`src/render.rs` の unit テスト
(`absolute_damage_collapses_the_gles_draw_rect` /
`absolute_damage_matches_relative_damage_only_for_full_output_damage`) で
固定している。
