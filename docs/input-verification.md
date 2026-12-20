# 実機入力検証手順 (残課題)

DRM 実機 (2画面) で **まだ実操作で確認していない入力経路** を、再現可能な手順と
期待結果つきでまとめる文書です。自動回帰(unit / headless E2E) で構造は担保済み、
残っているのは **実 device・実画面での確認だけ** の項目に限定しています。

- 対象: DRM 実機 (i915/AMD)、`--features drm` build
- 関連: [2画面 実機検証チェックリスト](two-screen-check.md) (P0 protocol/DOM/UiScene)、
  [ロードマップ D-6](roadmap.md#ws-1-daily-driver-化-p0)
- 対象外: **tablet-tool pen events** (F1/F3対象外、未実装・未広告)

> 手順書中の記号はそのまま使う。判定は「期待」を満たすかで記録し、
> 落ちた項目はログと JSON を添えて報告する。

---

## 0. 観測の土台

### 0.1 接続deviceの確認 (新規)

`/api/state` に read-only の `inputDevices` を公開している。実機の
device 名・関連connector・absolute motion を実際に送ったdevice を確認できる。

```bash
# 実機 (Compositor起動中)
./scripts/input-devices.sh
# 既定 token/base を変えたい場合
MISTY_TOKEN=... MISTY_BASE=http://127.0.0.1:3940 ./scripts/input-devices.sh
```

出力例:

```
3 device(s)
- name=SynPS/2_Synaptics Touchpad sysname=event5 connector=eDP-1 absolute=no capabilities=pointer
- name=HDMI-A-1-1 conn sysname=event7 connector=HDMI-A-1 absolute=yes capabilities=pointer
absolute motion/touch を送った device: event7
```

- `connector` … device が関連付いた **kernel connector** (`eDP-1` / `HDMI-A-1`)。
  `Device::output_name()` 一致を優先し、一致なし/未指定時は先頭mapped outputへfallback。
  関連付けは DeviceRemoved まで不変。
- `absolute` … そのdeviceが **実際に absolute motion / touch を送った** か。
  実absolute入力の検証可否をこれ来判断する。

### 0.2 出力側の確認

```bash
curl -s -H "X-Misty-Token: $TOKEN" http://127.0.0.1:3940/api/outputs | python3 -m json.tool
```

`name` (例 `misty-drm-HDMIA-1`) と `connector`/座標/解像度を確認)。
connector 名は `journalctl -k | grep -i drm` の `cardN-HDMI-A-1` 形式に対応する。

### 0.3 ログ

Compositor は `RUST_LOG=info` で起動し、`/tmp/misty-input-verify.log` へ保存する。
device追加/削除・connector関連付けは debug レベルで記録されている。

---

## IV-1: absolute pointer / touch device の出力関連付け (F1)

**前提**: absolute device (タッチパネル等) が接続されていること。
実機には tablet-tool pen 以外に該当deviceが無い場合が多く、その場合は
**「対象deviceなし」として未検証のまま記録**する (推測で PASS 扱いしない)。

**手順**:

1. `./scripts/input-devices.sh` で対象deviceの `sysname` と `connector` を確認する。
2. 対象deviceのconnectorに対応する出力へApps を1つ起動する (例: `foot`)。
3. deviceの **画面上の位置** (端/中央) を触る、またはクリックする。
4. カーソルが触った位置へ移動する (global logical 座標が一致) ことを確認する。

**期待**:

- `connector` が device の kernel connector と一致する (fallback した
  場合は先頭mapped output = `connector` が最初の出力名になっている)。
- カーソル位置が触った位置と一致する (出力境界を跨いでも飛ばない)。
- 同じ device で2回目のタッチ位置も前回位置から連続 (初回 delta 0)。
**記録**: `scripts/input-devices.sh` の出力、connector名、cursor 位置の観察結果。

**自動検証結果 (2026-12-20, 実機 DRM / uinput)**:

`/dev/uinput` に `input` グループ書き込み権限を付与した実機で、
`scripts/device-verify/uinput-absolute-check.sh` を実行した。

- 2 台の virtual absolute device が `inputDevices` に現れ、どちらも
  `absolute: true` かつ `connector: "eDP-1"` として関連付いた。
- absolute pointer を正規化座標 `(0.75, 0.5)` へ動かすと、1920x1080 の先頭出力
  (`misty-drm-EmbeddedDisplayPort-1`) で `/api/state.pointer` は
  `(1438.56, 539.46)` となり、期待値 `(1440, 540)` と 1.5px 以内で一致した。
- 結果: **PASS=2 / FAIL=0**。`ydotool` の virtual device は従来どおり
  `absolute=false` で代替にならない。

---

## IV-2: 複数 absolute device の同時使用 (F3)

**前提**: absolute device が2つ以上 (例: 内蔵タッチパネル + 外付タッチパネル)。

**手順**:

1. 2つのdeviceの `sysname` を `./scripts/input-devices.sh` で確認する。
2. device A で出力1の端を触る → device B で出力2の端を触る → =device A へ戻る。
3. 各deviceでのカーソル位置を記録する。

**期待**:

- device ごとに前回位置の履歴が分離される (B→A の切替時に A のカーソルが
  B の最終位置へ飛ばない)。
- 各deviceの初回サンプルは delta 0 (初回位置への跳躍なし)。

**自動検証結果 (2026-12-20, 実機 DRM / uinput)**:

- 上記 IV-1 のスクリプトで 2 台の virtual absolute device を同時登録し、両方が
  `inputDevices` に `absolute: true` + connector 付きで現れることを確認した
  (**PASS=2 / FAIL=0**)。
- device 別の絶対座標履歴分離と最初のサンプル delta 0 は
  `src/input.rs` の `absolute_delta_is_isolated_per_device_and_first_sample_is_zero` /
  `synthetic_absolute_history_is_separate_from_physical_devices` と
  `src/backend_drm.rs` の device 削除時履歴クリア unit test で固定済み。

---

## IV-3: pointer-constraints と absolute device の併用 (F1 × constraints)

**前提**: `examples/fake-pointer-constraints.rs` (protocol回帰client) と、
absolute device。

**手順**:

1. `fake-pointer-constraints` を起動し、locked / confined を各1回要求する。
2. device で pointer を動かす。
3. 制約領域の内/外で挙動を観察する。

**期待**:

- locked: absolute motion が抑止される。ただし **relative-pointer event は
  維持**される (delta だけが残る)。
- confined: 領域外でもabsolute位置は保持され、motion は抑止される。
  領域境界へ **clip される前の relative motion は drop しない**。
- 制約の解除後は通常どおり absolute motion が効く。

**自動検証結果 (2026-12-20, 実機 DRM / uinput)**:

`scripts/device-verify/uinput-constraint-check.sh` を実機 (eDP 1920x1080,
DRM release build) で実行し、**PASS=4 / FAIL=0** を確認した。
`scripts/device-verify/uinput_emit.py` は absolute pointer device
(`BTN_LEFT` + `ABS_X/Y` + `INPUT_PROP_POINTER`) を生成し、compositor の
`inputDevices` に登録されたことを確認してからイベントを送る。

- **locked**: 1 回目の絶対座標で full-screen layer surface に focus し persistent
  lock が発動。2 回目の絶対座標は `wl_pointer.motion` を送らず、`/api/state.pointer`
  も 1 回目の位置のまま保持された。一方 `zwp_relative_pointer_v1` には出力 aspect
  と一致する相対 delta が届いた。surface を null-buffer commit で unmap すると
  `unlocked` が 1 回届き、解除後の absolute pointer 移動で通常どおり pointer が
  移動した。
- **confined**: layer surface 上の絶対座標制約領域を
  `FAKE_POINTER_CONSTRAINTS_REGION=0,0,960,540` (上記出力の左上 1/4) とし、
  領域内 `(0.2, 0.2)` から領域外 `(0.75, 0.75)` へ移動。領域外では
  `motion_after_confined` が増えず absolute 位置を保持したまま、clip 前の相対
  delta が維持された。client 終了で拘束が解除されると、次の absolute pointer
  移動は通常どおり反映された。
- 回帰 client `examples/fake-pointer-constraints.rs` に任意の制約領域を指定する
  `FAKE_POINTER_CONSTRAINTS_REGION=x,y,w,h` を追加した (未指定時は従来の surface
  全体)。

---

## IV-4: click grab と client DnD の併用 (F4)

**前提**: pointer button を押したまま移動するclient (D&D 対応GTK等) と、
click grab を使うclient の両方。

**手順**:

1. D&D client 上で button を押下し、のままドラッグする。
2. 同時に別のclient が click grab を保持している状態を作る。
3. D&D が継続するか、click grab が解放されるかを観察する。

**期待**:

- 開始 surface が **別** の grab は維持される (target cleanup では解除されない)。
- D&D 対象の surface を開始surfaceとする grab だけが解除される。
- どちらの client も固まらない。

**自動検証結果 (2026-12-18, protocol E2E)**:

`tests/e2e.sh` の `== client drag-and-drop (IV-4) ==` と
`examples/fake-dnd.rs` で、source client が pointer button press の serial を使って
implicit click grab 中に `wl_data_device.start_drag` を発行し、target client の別窓へ
pointer motion で drag offer を届かせ、offer の accept / Copy action 交渉 / button
release による drop / `dnd_drop_performed` / `dnd_finished` まで完了することを確認する。
cleanup の開始 surface 別判定は `src/pointer.rs` の unit test
`target_cleanup_only_releases_a_grab_started_on_the_target` で固定済み。

---

## IV-5: XDG popup 親子 menu (F2)

**前提**: サブメニューを持つGTK/Qt アプリ (例: `yad` の設定画面、
`foot` の context menu、GTK の Galculator 等)。

**手順**:

1. 親メニューを開く。
2. サブメニュー (子 popup) を開く。
3. 親/子の z-order と配置、入力の到達を観察する。

**期待**:

- 子 popup が親より前面に出る。
- 子 popup 上のクリックが子popupへ届く (親が奪わない)。
- popup チェーンの破棄 (親 closes) で子も破棄される。

**自動検証結果 (2026-12-17, 一部完了)**:

headless protocol E2E と winit 実ピクセル E2E で自動化済み。

- `tests/e2e.sh` の `== XDG popup parent/child menu (headless) ==`:
  `examples/fake-xdg-popup.rs` が root toplevel の上に parent popup (120x80) と
  child popup (60x40) を重ねて作成し、以下を確認する。
  - 両 popup の configure 位置/サイズが取得され、buffer commit まで完了する。
  - child 領域の合成クリックは child だけに届き (parent には届かない)、
    parent-local 座標が一致する = 子が親より前面。
  - parent 領域のみのクリックは parent に届き、local 座標が一致する。
  - `/api/close` (toplevel close) で child → parent → toplevel の順に破棄され、
    `/api/windows` から窓が消える。
- `tests/e2e.sh` の `== XDG popup draw order ==` (winit + grim):
  root < parent < child の描画順を実ピクセルで確認する
  (root 背景 / parent のみ領域 / child 中心の色を state の configure から算出)。
- 実機での目視 (GTK/Qt アプリの実メニュー) は未実施。

---

## IV-6: layer-shell surface の配置と座標 (multi-output)

**前提**: layer-shell を使うclient。最小回帰client `examples/fake-layer-shell.rs`
(`FAKE_LAYER_OUTPUT_INDEX` で対象 `wl_output` 添字を選択可) を使う。

**手順**:

1. layer-shell surface を `top` anchor で要求する。
2. 出力境界をまたいで配置し、global→output-local→inverse transform の
   変換が正しいか確認する (pointer を ENG button に置く)。
3. transform 付き出力 (90/270) でも配置と hit-test を確認する。

**期待**:

- layer surface は anchor 側に配置され、端の1px误差以外的ずれがない。
- pointer が layer 上の ENG button を正しく hit する。
- transform 出力でも座標が一致する (既知制限: fractional-scale は最大1px差)。
- layer-shell は overlay より前 (z-order: background → window → layer → overlay)。

**自動検証結果 (2026-12-17, 自動検証済み)**:

`tests/e2e.sh` の `== wlr-layer-shell multi-output / transform (headless) ==` で
2出力 (各 800x600, 2番目は x=800) の headless compositor を使い、以下を確認する。

- `FAKE_LAYER_OUTPUT_INDEX=1` と `FAKE_LAYER_ANCHOR=top,right` (400x100) を指定した
  layer-shell client が2番目の出力 `misty-headless-1` に configure され、
  `/api/layers` に output=`misty-headless-1` / local x=400 / y=0 / w=400 / h=100 /
  anchor top+right で現れる。
- 2番目の出力上の global (1250,50) への `forward:true` pointer motion が
  layer-local (50,50) に届く。
- `wlr-output-management-v1` で出力1 (head index 1) を90度・270度に回転すると
  logical size が 800x600 → 600x800 になり、右寄せ layer が local x=200 へ
  再配置される。回転後の global (1050,50) も layer-local (50,50) に一致する。
- normal へ復元すると layer の配置が local x=400 に戻る。
- 既知制限: fractional-scale の端数差、および overlay との実ピクセル z-order の
  専用テストはこの節では扱わない (overlay/layer の描画順は別途 layer scene E2E で検証)。

---

## IV-7: IME 候補窓 (popup) の位置追従

**前提**: 外部IME (fcitx5) 接続済み。**release build** を使う (debug build は
CPU scene render 遅延で IME 内部 auto-repeat が誤発火し、誤診する)。

**手順**:

1. 内蔵UI (scene) の `<input>` をクリックして focus する。
2. Japanese 入力模式下で文字を入力し、候補窓をCommite表示させる。
3. 候補窓がキャレット位置へ追従することを確認する。
4. 入力を確定し、候補窓が消えることを確認する。

**期待**:

- 候補窓はキャレット位置 (scene-local 座標 → global 座標) に表示される。
- transform 出力 でも位置が一致する。
- 確定後に候補窓と preedit が消える。

**自動検証結果 (2026-12-18, headless E2E)**:

`examples/fake-ime-popup.rs` と `tests/e2e.sh` の
`== IME popup position tracking (headless) ==` で、text-input-v3 の cursor
rectangle `(24,14,2,18)` が `zwp_input_popup_surface_v2.text_input_rectangle` へ
届くこと、`/api/ime` の `popup_list` が focused window の origin +
rectangle 位置 (`window.x+24, window.y+14`) と rectangle を返すこと、cursor を
`(80,40,2,20)` へ移すと popup geometry が追従すること、popup 破棄で
`/api/ime.popups=0` になること、text-input disable で IME が deactivate し
popup が消えることを確認した。実機 fcitx5 での確認は手順
[device-testing.md](device-testing.md) と `scripts/ime-verify.sh` を参照。

**関連**: [実機IMEの自動検証](../scripts/ime-verify.sh) (自動検証側)

---

## IV-8: tablet-tool pen (対象外宣言)

tablet-tool pen events は **対象外**。実装・広告しておらず、本手順でも
検証しない。absolute device として pen を扱う要件は將来的な課題であり、
現時点のロードマップにも含めない (F1/F3 対象外)。

---

## 判定表

| ID | 項目 | 期待 | 状態 |
|---|---|---|---|
| IV-1 | absolute device → connector関連付け | 関連付くconnectorと一致・カーソル位置一致 | **実機検証済み (2026-12-20)**: `scripts/device-verify/uinput-absolute-check.sh` PASS=2/0。2 台の uinput absolute device が connector 付きで検出、absolute pointer `(0.75,0.5)` が期待座標と 1.5px 以内で一致 |
| IV-2 | 複数absolute device | device別履歴分離・初回delta 0 | **実機検証済み (2026-12-20)**: 同スクリプトで 2 台同時登録と connector 関連付けを確認。device 別履歴分離・初回 delta 0 は unit test で固定 |
| IV-3 | pointer-constraints × absolute | motion抑止・relative維持・解除後復帰 | **実機検証済み (2026-12-20)**: `scripts/device-verify/uinput-constraint-check.sh` PASS=4/0。locked / confined とも absolute motion 抑止・relative delta 維持・unmap/終了後の復帰を確認 |
| IV-4 | click grab × client DnD | 開始surface別cleanupでgrab維持/解除 | **自動検証済み (2026-12-18)**: headless protocol E2E (`examples/fake-dnd.rs`, `== client drag-and-drop (IV-4) ==`) で click grab serial の start_drag、offer accept / Copy 交渉、drop / finish を確認。cleanup 開始 surface 別判定は unit test で固定 |
| IV-5 | XDG popup 親子menu | 子が親より前面・入力が子へ届く | **自動検証済み (2026-12-17)**: headless protocol E2E (configure / child 入力 / parent 入力 / close 連鎖破棄) と winit pixel E2E (root<parent<child)。実機目視は未実施 |
| IV-6 | layer-shell 出力別配置 | anchor配置・座標一致・z-order | **自動検証済み (2026-12-17)**: 2出力 anchor / 90・270度回転の再配置 / pointer local座標 / 復元を headless E2E で確認。overlay との実ピクセル z-order は別テストに委譲 |
| IV-7 | IME 候補窓 追従 | キャレット位置へ表示・確定後消える | **自動検証済み (2026-12-18, headless)**: `examples/fake-ime-popup.rs` で cursor rectangle 通知・window origin+rectangle 位置・move 追従・popup 破棄・disable 時の deactivate を確認。実機 fcitx5 は手順記載 |
| IV-8 | tablet-tool pen | 対象外 (対象外宣言) | 対象外 |

項目ごとの実施日・実機・connector・所見を追記して更新する。
