# Atlas: タイル×窓 統合設計

実アプリ (foot 等) を**タイルの中身**として表示するための設計。
現状は窓配置 (`spots`) とタイルが独立しており、両者を統合する。

対象は `samples/configs/atlas.js` (JS側) と Nexus API の不足分。
Nexus 本体 (Rust) は「窓ID と配置の適用」だけを担い、**タイルの意味論は JS が持つ**
という現在の方針を維持する。

## 1. 対応モデル (tile ↔ window)

- ワークスペースは `tiles: Tile[]` を持ち、各 `Tile` に**割当窓ID** `win` を持たせる。
  ```js
  Tile = { col, row, cs, rs, win }   // win: number | null
  ```
- 窓の配置は所属タイルの矩形から導出する (JSの `__nexus_on_layout` 内)。
  ```
  x = tile.col * cellW + WIN_MARGIN
  y = tile.row * cellH + WIN_MARGIN
  w = tile.cs  * cellW - 2*WIN_MARGIN
  h = tile.rs  * cellH - 2*WIN_MARGIN
  ```
  → 窓余白 (`window.margin = WIN_MARGIN`) と一致させる。
- 窓は**必ずいずれかのタイルに属する**。属さない窓が生じた場合
  (起動直後・新規生成) は空きタイルへ自動割当する。空きが無ければ
  最寄りセルに 1x1 タイルを作って割り当てる。
- タイルは窓より先に描かれない (空きタイルは基盤marks、窓ありタイルは基盤なし)。
  既存の「空きタイルのみクリーム塗り」を維持する。

## 2. フォーカス統合

現状は「選択タイル `sel`」と「アクティブ窓 `active_window`」の二重管理。
これを **選択タイル = フォーカス** の一本化する。

- タイルフォーカス移動 (`←→↑↓`) 時:
  - 移動先タイルに窓があれば `Nexus.focus(win)` を呼ぶ。
  - 窓が無ければ `sel` のみ更新 (窓フォーカスは維持 or 解除)。
- `window-focused` イベント (クリック・JSのfocus・新規窓) 受信時:
  - その窓を持つタイルを `sel` に設定し、`relayout()`。
- タイルクリック: タイルを**名前付きマーク** (`name: "tile:<i>"`) として登録し、
  `Nexus.on("mark")` で選択＋窓フォーカスを行う (現状は無名マークで反応しない)。
- 背景クリック (Rust側で全窓非アクティブ化・P1-11) は `sel` を保持する
  (タイル選択は視覚的なカーソル。窓フォーカスだけ外れる)。

### ビューポート航行 (無限キャンバス)
- `←→↑↓` は可視領域内の最寄りタイルへ `sel` を移す (カメラは動かさない)。
- フォーカスタイルが押下方向の可視端に接しているときは、`sel` を据え置きで
  ビューポートを (可視セル数−1) だけ押下方向へシフトする。窓は反対端へ移る。
  画面外にタイルがあっても端ではパン優先 (パンで現れてから次押下で移動)。
- 1x1表示・全体表示 (cam.z=0) はパンせず通常移動し、カメラを `sel` へ追従させる。
- ズーム時のみ `centerOnSel()` で `sel` を中央へ。窓フォーカス・タイルクリックは
  `sel` が画面外へ出るときだけ追従する (`ensureSelVisible()`)。
- カメラ・リフロー (`cameraReflow`、既定ON): パンで可視域からはみ出したタイルは
  可視部分だけの `base` へ縮め、元の矩形を `t.saved` に記憶する。元のカメラへ戻り
  `saved` 矩形が可視域へ完全に入ると元の形へ復元する (`reflowViewportTiles()`)。
  これにより「半分だけ見える合成タイル」が無くなり、端の合成タイルへフォーカスを
  移したときの中央寄せジャンプも起きない。追加/分割/合成/削除/リサイズ/ドラッグ/
  新規窓などの構造編集は `commitCameraReflow()` で記憶を破棄し、その時点の形を正とする。
- カメラ移動のアニメーション: パン/ズームでは全タイル基盤 (Marks) を1つの
  カメラ変換 (アフィン) でまとめて補間する (`src/anim.rs` の `RectAnim`/`Affine`)。
  JSが前フレームのカメラ→今回のカメラの画面変換を `setMarks(marks,{camera})` で
  渡し、Rustが各目標矩形を逆変換して前フレーム位置から窓と同じ時間・easingで
  動かす。全タイルが同じ変換で動くため重なり・バラけが起きない。パンでは変換が
  平行移動のみ (サイズ不変) なので合成タイルも変形しない。変換の無い構造編集は
  即時配置する。パン中に可視域外へ出たタイルはMarksから消えるため即時に消える
  (スライドアウトはしない)。

### API不足
- `Nexus.focus(id)` はある。**`Nexus.blur()` (窓フォーカス解除) を新設**し、
  空きタイル選択時に使う。Rust: `set_keyboard_focus(None)` + 全窓
  `set_activated(false)` 相当 (P1-11の `deactivate_all` を公開)。

## 3. サイズ: reflow と optical の使い分け

「フォーカスされたタイルは読める。それ以外はサムネイル」を原則とする。

| 状態 | 対象タイル | サイズ方式 | 入力 |
|---|---|---|---|
| 単一セル表示 (vw=vh=1) | フォーカスタイル | reflow (buf = 表示サイズ) | 有効 |
| 複数セル表示 (ズームアウト) | フォーカスタイル | reflow (表示サイズ) | 有効 |
| 複数セル表示 | 非フォーカスタイル | optical (canvas固定→縮小) | 無効 (クリックでフォーカス移動のみ) |
| 全体表示 (cam.z=0) | すべて | optical | 無効 |

- `bufW/bufH` は「非フォーカスの可視窓」のみ指定し、フォーカス窓と
  単一セル時は指定しない (=表示サイズでreflow)。
- 非フォーカス窓へのクリックは「そのタイルをフォーカスして reflow」に繋げる。
  (Rustのポインタ転送は投げず、`mark` もしくは `window-focused` 経由で処理)

## 4. 生成フロー

1. `Ctrl+Alt+T` → `Nexus.launch`。
2. `window-opened` 受信 → フォーカスタイルが空なら割当、埋まっていれば
   最寄り空きセルへ 1x1 タイルを作成して割当。
3. `relayout()` で `__nexus_on_layout` が所属タイルから配置を返す。
4. 新規窓は画面中心からスライドイン (P1-11、Rust側)。

## 5. 移動/リサイズ

- **移動**: `Ctrl+Alt+左ドラッグ`で窓を掴み、離した位置のセルへ**スナップ**。
  Rustがドラッグ中は窓をポインタに追従させ、離した時に
  `window-drag-drop {id, x, y}` を発行 → JSが最寄りセル/タイルを決めて割当更新。
- **リサイズ**: 既存の `Ctrl+Alt+Shift+hjkl` (1セル単位) を維持。
  タイルの端ドラッグは将来拡張 (今回は対象外)。
- クライアントの `move_request`/`resize_request` は引き続き無視
  (タイル配置が正)。サーバサイド装飾は維持。

## 6. Rust (Nexus) 側の変更点まとめ

1. `Nexus.blur()` API + capabilities 追加。
2. `window-drag-drop {id,x,y}` イベント (SSE/`Nexus.on`) 追加。
   - `Ctrl+Alt+左ドラッグ`で `NexusState.drag` を開始し、`PointerMotionAbsolute`
     で窓を追従、`PointerButton` release で発行。
3. `marks` のクリックで `mark` イベント発行は既存。JSが `tile:<i>` を
   named mark として登録すれば選択できる (Rust変更不要)。

## 7. 段階的実装

1. [完了] 設計: 本ドキュメント
2. [完了] Rust: `window-drag-drop` と `Nexus.blur()`
3. [完了] Atlas JS: タイルへの窓割当 + フォーカス統合 + reflow/optical 使い分け
   - `Tile.win`、`assignTile`/`syncSpots`/`detachWin`、`window-opened/closed`
   - `←→↑↓` で `Nexus.focus`/`blur`、`window-focused` で `sel` 同期
   - フォーカスタイル reflow / それ以外 optical (cam.z=0 は全 optical)
4. [完了] Atlas JS: tile named mark (`tile:<i>`) + drag-drop ハンドラ
   - 空きタイルへ移動、占有タイルとは窓を交換、無ければ1x1タイル生成
5. [完了] e2e: 合成整合・窓割当・フォーカス往復の検証

### 実装上の注意
- `cs/rs` は表示サイズ (ズームで `applyTilesFit` が上限clamp)、
  `base.{cs,rs}` が正準サイズ。**構造操作 (分割/合成/リサイズ/重なり判定) は必ず base**
  で行う (表示サイズで行うと単一セル表示時に不正合成が起きた)。
- `spots` は窓→矩形の配置キャッシュで全WS共有。窓付きタイルから `syncSpots()` で
  書き戻す。窓の所属は `Tile.win`、キャッシュ失効は `detachWin` が担う。

