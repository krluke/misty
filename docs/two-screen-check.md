# 2画面 実機検証チェックリスト

出力別オーバーレイ (`Nexus.setOverlayFor`)・fractional scale 対応・import
ホットリロードの**実機 (DRM) 確認**手順。Phase 4 の最後の穴。

- 対象: 2台目のモニターを接続した DRM 実機 (i915/AMD、TTY から起動)
- 対応済み: `c6f95ce` (出力別overlay) / `5d9f09d` (出力別描画状態・scale修正・importホットリロード)
- 開発機では release ビルドが重いので、**実機で release ビルド**する

---

## 0. 実機へ反映

開発機 (`/home/krluke/Personal/Compositor`) から:

```bash
cd /home/krluke/Personal/Compositor
tar --exclude=target --exclude=.git --exclude=result -czf - . \
  | ssh luke@192.168.3.3 'tar -xzf - -C /home/luke/Compositor'
```

実機で:

```bash
ssh luke@192.168.3.3
cd ~/Compositor
nix develop -c cargo build --release --features drm --bin nexus-compositor
```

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
  nix develop .#runtime --command ./target/release/nexus-compositor 2>&1 | tee /tmp/nexus-2screen.log
```

> `--features drm` は **cargo build** のオプションであって、実行バイナリの
> オプションではありません (`nexus-compositor --features drm` は
> 不明なオプションで終了します)。DRM版は事前に
> `cargo build --release --features drm` でビルドしたバイナリを使います。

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
  nix develop .#runtime --command ./target/release/nexus-compositor > /tmp/nexus-2screen.log 2>&1 &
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

> 1個しか出ない場合: connector が `connected` になっているか、
> `NEXUS_OUTPUT` で出力を絞っていないかを確認する。

## 4. 出力別オーバーレイ (画面で見える確認)

- モニター1に `DISPLAY 1 · <name>`、モニター2に `DISPLAY 2 · <name>` が出る。
- **両方同じ内容にならない**こと (共有1枚だと同じ表示になる)。
- 文字が画面外にはみ出さないこと (物理px 1:1 描画)。

## 5. 状態分離 (API 側)

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/debug | python3 -m json.tool
```

期待:

- `overlays[]` に **2件** (出力名ごと)
- 各件が `{"output": "<name>", "hash": <different>, "tex": true, "animating": false, "frames": N}`
- 2件の `hash` が **異なる** (同じなら共有された state が残っている)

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

## 6. 毎フレーム再描画バグがないこと

```bash
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/stats/frame | python3 -m json.tool
sleep 5
curl -s -H "X-Nexus-Token: $TOKEN" http://127.0.0.1:3939/api/stats/frame | python3 -m json.tool
```

期待 (`multi-output-example.js` の静止HTMLなら):

- `overlay_renders` が 5秒で **増えない** (増殖しているなら毎フレーム再描画バグ)
- `overlay_animating` が `false`
- `frames_total` が増え、`fps` が妥当 (60前後)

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

## 8. fractional scale (P0-4 の実測)

別|scale| で起動し直し、**オーバーレイと方眼が scale 倍で拡大されていない**か確認:

```bash
NEXUS_SCALE=1.5 NEXUS_DPMS_TIMEOUT=0 NEXUS_CONFIG=examples/multi-output-example.js \
  nix develop .#runtime --command ./target/release/nexus-compositor
```

- `DISPLAY n` の文字が **1.5倍** (物理px換算) で、**画面中央**に見えるのが正しい。
  - 大きさが 1.5倍なのに **右下寄り** なら「シーン要素が scale 倍された」旧バグ。
  - 文字が **小さい** (1/1.5倍) なら「screencopy が実バッファの2倍サイズを要求した」旧バグ。
- 方眼 (`Nexus.configure({grid:{show:true}})` 相当) の **間隔が論理px基準**で保たれること。
- `NEXUS_DPMS_TIMEOUT=0` を付けると無入力での画面消灯を防げる (確認中は推奨)。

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

全部クリアで **Phase 4 (マルチ出力) 完了**。1つでも落ちた項目は
`/tmp/nexus-2screen.log` と上記JSONを添えて報告する。

## 実測結果 (2026-11-19)

実機: nixos-btw / i915 / eDP-1 (ノートPC) + HDMI-A-1 (外付け) とも
1920x1080@60。SSH 経由の seat-less 直接 open (`NEXUS_DRM_NO_SEAT=1`) で実行。

| 項目 | scale=1.0 | scale=1.5 |
|---|---|---|
| `/api/outputs` | 2件 (0,0) / (1920,0)、各 1920x1080 | 2件 (0,0) / (1280,0)、各 1280x720 (論理) |
| `/api/debug` overlays | 2件・hash 相違・tex=true | 2件・hash 相違・tex=true |
| `/api/overlay-for` 差し替え | 片方のみ hash 変化・解除で復帰 | 同左 |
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
