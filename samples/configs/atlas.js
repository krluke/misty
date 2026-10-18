// Atlas: タイル・ワークスペース (メニュー制)。
// NEXUS_CONFIG=samples/configs/atlas.js cargo run
//
// 考え方 (ゲームのメニュー画面方式):
// - 起動直後はセンタータイル=メニュー画面。アプリ起動はできない。
//   できるのはWorkspace (作業空間) の作成・選択のみ
// - メニューで行を選んでワークスペースに入ると、Niri的な
//   グリッド内自由配置の体験が始まる
// - グリッド寸法は画面アスペクト比に従う (COLSxROWS、セルは正方形に近い)
// - Mキー (Ctrl+Alt+M) でメニュー⇔作業空間を往復する
// - タイル (作業空間のみ): Enter=追加 / Q=削除 / ←→↑↓=フォーカス移動 /
//   \=長辺分割 / [=縦合成 ]=横合成 / -+ または Ctrl+Alt+スクロールでズーム。
//   WS入場直後は非表示。全体表示 (Ctrl+Alt+O) 中はEnter無効。
//   ズーム段は 1→2→3→4→8 セル。ズームでタイルは表示領域に追従
//   (2x2表示の縦長1x2→単一セルで1x1→縮小で1x2へ復帰)
//   ズームのたびフォーカスタイルを画面中央に表示する。
//   ←→↑↓ は無限キャンバス航行: 可視領域内をフォーカス移動し、フォーカスタイルが
//   押下方向の可視端に接していると、フォーカスは据え置きでビューポートを
//   (可視セル数−1) だけ押下方向へシフトする。画面外にタイルがあっても端はパン優先。
//   1x1表示・全体表示は通常移動 (カメラはフォーカスへ追従)。
//   パンで可視域からはみ出したタイルは可視部分だけの形に自動調整し (合成タイルは
//   境界で分割相当)、元のカメラへ戻ると元の合成形へ復元する (cameraReflow。既定ON。
//   Ctrl+Alt+Shift+R でON/OFF、または cameraReflow を false に)
//   拡大縮小は animations.zoom で時間・easing を設定できる。
//   Qはタイルが無ければ従来どおり最前面の窓を閉じる
// - Ctrl+Alt+左ドラッグ: 窓を掴んで離した位置のセルへスナップ (window-drag-drop)
// - 窓はタイルの「中身」。窓を開くとフォーカスタイル(無ければ最寄り空き)へ割当て、
//   フォーカス移動・タイルクリックで窓フォーカスも追従する (Tiles↔Windows 統合)
//
// XKBコード (evdev+8)。T=28 Enter=36 Q=24 M=58 N=57 W=25
// h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35 \=51
// 矢印 ←=113 →=114 ↑=111 ↓=116
(async () => {
  // 正方グリッド (セルは画面アスペクト比と同形で画面にフィット)
  const COLS = 8;
  const ROWS = 8;
  // ズーム段 (可視セル数)。cam.z はこの添字で、0=グリッド全体 → ZMAX=単一セル。
  // 1→2→3→4→8 の順に段階的にズームする。
  const ZOOMS = [
    { c: 8, r: 8 },
    { c: 4, r: 4 },
    { c: 3, r: 3 },
    { c: 2, r: 2 },
    { c: 1, r: 1 },
  ];
  const ZMAX = ZOOMS.length - 1;
  // 窓の形。タイル基盤 (空きタイルの塗り・選択枠) も同じ余白・角丸で描き、
  // 実ウィンドウと見分けが付かないようにする (Rust側 window.margin と一致させる)
  const WIN_MARGIN = 8;
  const WIN_RADIUS = 12;

  const gridRows = () => ROWS;

  const cam = { cx: 3, cy: 3, z: ZMAX };
  const spots = {}; // id -> {col,row,cs,rs,auto?} 窓の仮配置。タイルがあればタイルに従う
  // タイル: グリッド上の矩形 {col,row,cs,rs}。WSごとに保持する。
  // タイルはアプリを載せる枠で、WSを開いた直後は空 (何も表示しない)。
  const workspaces = [{ name: "home", cx: 3, cy: 3, z: ZMAX, tiles: [], sel: -1 }];
  let curWs = 0;
  let tiles = workspaces[0].tiles;
  let sel = -1;
  // カメラパンで可視域からはみ出したタイルを可視部分へ自動調整し、元のカメラへ
  // 戻ると合成前の形へ復元する (ユーザー設定。falseで無効=従来のクリップ表示)
  let cameraReflow = true;
  // mode: "menu" (センタータイル) | "ws" (作業空間)
  let mode = "menu";
  let menuSel = 0;
  const focusTile = { col: 0, row: 0 };

  const saveWs = () => {
    workspaces[curWs].tiles = tiles;
    workspaces[curWs].sel = sel;
  };
  const selTile = () => (sel >= 0 && sel < tiles.length ? tiles[sel] : null);

  // 可視セル数 (矩形)。ズームしてもアスペクトは保たれる
  const vw = () => Math.max(1, Math.min(COLS, ZOOMS[cam.z].c));
  const vh = () => Math.max(1, Math.min(gridRows(), ZOOMS[cam.z].r));
  const clampCam = () => {
    cam.cx = Math.max(0, Math.min(COLS - vw(), cam.cx));
    cam.cy = Math.max(0, Math.min(gridRows() - vh(), cam.cy));
  };

  // フォーカス中 (選択中) タイルを画面中央へ。タイルが無ければ現在の中心を保つ。
  // ズーム・フォーカス移動のたびに呼ぶことで、常にフォーカスが中央に来る。
  const centerOnSel = () => {
    const t = selTile();
    const fx = t ? t.col + t.cs / 2 : cam.cx + vw() / 2;
    const fy = t ? t.row + t.rs / 2 : cam.cy + vh() / 2;
    cam.cx = Math.round(fx - vw() / 2);
    cam.cy = Math.round(fy - vh() / 2);
    clampCam();
  };

  // グリッド中央の単一セルへ (新規WS・入室時の起点。タイルはここに置かれる)
  const centerCam = () => {
    cam.cx = Math.floor((COLS - 1) / 2);
    cam.cy = Math.floor((ROWS - 1) / 2);
    cam.z = ZMAX;
    clampCam();
    focusTile.col = cam.cx;
    focusTile.row = cam.cy;
  };

  // ---- タイル操作 (追加・分割・合成・フォーカス) ----
  const clampSel = () => {
    if (tiles.length === 0) sel = -1;
    else if (sel < 0) sel = 0;
    else if (sel >= tiles.length) sel = tiles.length - 1;
  };

  // 可視グリッドに新しいタイルを1つ追加する。
  // 単一セル表示: そのセルに1x1。
  // 縮小表示: 列優先で最初の空きセルを探し、その下方向の連続空きを高さいっぱいの
  //   縦タイルにする (空の列なら可視高さいっぱい)。空きセルが無ければ追加しない。
  const addTile = () => {
    commitCameraReflow();
    // 全体表示 (グリッド全体) ではタイルを生成しない
    if (cam.z === 0) return;
    if (vw() === 1 && vh() === 1) {
      if (!overlaps(cam.cx, cam.cy, 1, 1)) {
        tiles.push({ col: cam.cx, row: cam.cy, cs: 1, rs: 1, win: null, base: { cs: 1, rs: 1 } });
      }
      sel = tiles.length - 1;
      return;
    }
    for (let c = cam.cx; c < cam.cx + vw(); c++) {
      for (let r = cam.cy; r < cam.cy + vh(); r++) {
        if (overlaps(c, r, 1, 1)) continue;
        let rs = 1;
        while (r + rs < cam.cy + vh() && !overlaps(c, r + rs, 1, 1)) rs++;
        tiles.push({ col: c, row: r, cs: 1, rs, win: null, base: { cs: 1, rs } });
        sel = tiles.length - 1;
        return;
      }
    }
  };

  // base(本来の大きさ)を取り出す。無ければ現在サイズで初期化。
  const baseOf = (t) => t.base || (t.base = { cs: t.cs, rs: t.rs });

  // baseを上限に、現在の表示領域へ収める (表示サイズ cs/rs のみ変化)。
  const fitTile = (t) => {
    const b = baseOf(t);
    t.cs = Math.min(b.cs, vw());
    t.rs = Math.min(b.rs, vh());
  };

  // ズーム・WS切替時: 各タイルを本来の大きさ base を上限に現在の表示領域へ収める。
  // 2x2表示の縦長タイル(1x2)は単一セル表示で1x1になり、縮小で元の1x2へ戻る。
  const applyTilesFit = () => {
    for (const t of tiles) fitTile(t);
  };

  // ---- カメラ・リフロー (パンで切れたタイルを可視部分へ) ----
  // パンで可視域からはみ出したタイルは、可視部分だけを残して元の矩形を saved に
  // 記憶する。元のカメラへ戻り saved 矩形が可視域へ完全に入ると元の形へ復元する。
  // 構造編集 (追加/分割/合成/削除/リサイズ/ドラッグ/新規窓) は commitCameraReflow で
  // 記憶を破棄し、その時点の形を正とする。
  const commitCameraReflow = () => {
    for (const t of tiles) t.saved = null;
  };
  // saved を元の形へ戻す。all=false なら可視域に完全に入るものだけ復元する。
  const restoreCameraReflow = (all) => {
    const vc = vw();
    const vr = vh();
    for (const t of tiles) {
      const s = t.saved;
      if (!s) continue;
      if (
        !all &&
        !(
          s.col >= cam.cx &&
          s.col + s.cs <= cam.cx + vc &&
          s.row >= cam.cy &&
          s.row + s.rs <= cam.cy + vr
        )
      ) {
        continue;
      }
      t.col = s.col;
      t.row = s.row;
      t.base = { cs: s.cs, rs: s.rs };
      t.saved = null;
      fitTile(t);
      console.log(`[atlas] camera-reflow restore ${s.col},${s.row} ${s.cs}x${s.rs}`);
    }
  };
  const reflowViewportTiles = () => {
    if (!cameraReflow) return;
    restoreCameraReflow(false);
    for (const t of tiles) {
      const b = baseOf(t);
      const c0 = Math.max(t.col, cam.cx);
      const c1 = Math.min(t.col + b.cs, cam.cx + vw());
      const r0 = Math.max(t.row, cam.cy);
      const r1 = Math.min(t.row + b.rs, cam.cy + vh());
      if (c0 >= c1 || r0 >= r1) continue; // 完全に可視域外 (残す)
      if (c0 === t.col && r0 === t.row && c1 === t.col + b.cs && r1 === t.row + b.rs) {
        continue; // 完全に可視 (変更なし)
      }
      if (!t.saved) t.saved = { col: t.col, row: t.row, cs: b.cs, rs: b.rs };
      console.log(`[atlas] camera-reflow clip ${t.col},${t.row} ${b.cs}x${b.rs}`);
      t.col = c0;
      t.row = r0;
      t.base = { cs: c1 - c0, rs: r1 - r0 };
      fitTile(t);
    }
    syncSpots();
  };

  // base矩形が (col,row,cs,rs) と重なるか。合成の妥当性検査に使う。
  const overlaps = (col, row, cs, rs) =>
    tiles.some((t) => {
      const b = baseOf(t);
      return col < t.col + b.cs && t.col < col + cs && row < t.row + b.rs && t.row < row + rs;
    });

  // フォーカス中タイルを長辺方向へ2分割 (縦長→上下、横長/正方→左右)。
  // 構造は常に base 上で操作し、表示サイズだけfitTileで追従させる。
  const splitTile = () => {
    const t = selTile();
    if (!t) return;
    commitCameraReflow();
    const b = baseOf(t);
    if (b.cs >= b.rs) {
      if (b.cs < 2) return;
      const half = b.cs >> 1;
      const nt = {
        col: t.col + half,
        row: t.row,
        cs: b.cs - half,
        rs: b.rs,
        win: null,
        base: { cs: b.cs - half, rs: b.rs },
      };
      tiles.push(nt);
      b.cs = half;
      fitTile(t);
      fitTile(nt);
    } else {
      if (b.rs < 2) return;
      const half = b.rs >> 1;
      const nt = {
        col: t.col,
        row: t.row + half,
        cs: b.cs,
        rs: b.rs - half,
        win: null,
        base: { cs: b.cs, rs: b.rs - half },
      };
      tiles.push(nt);
      b.rs = half;
      fitTile(t);
      fitTile(nt);
    }
    syncSpots();
  };

  // 直下 (無ければ直上) の同寸タイルと縦合成。base寸法が一致し隙間なく接する場合のみ。
  const mergeTileVert = () => {
    const t = selTile();
    if (!t) return;
    commitCameraReflow();
    const b = baseOf(t);
    const same = (o) => o !== t && o.col === t.col && baseOf(o).cs === b.cs;
    let i = tiles.findIndex((o) => same(o) && o.row === t.row + b.rs);
    if (i < 0) i = tiles.findIndex((o) => same(o) && o.row + baseOf(o).rs === t.row);
    if (i < 0) return;
    const o = tiles[i];
    if (t.win != null && o.win != null && t.win !== o.win) return;
    t.win = t.win != null ? t.win : o.win;
    t.row = Math.min(t.row, o.row);
    b.rs += baseOf(o).rs;
    tiles.splice(i, 1);
    sel = tiles.indexOf(t);
    fitTile(t);
    syncSpots();
  };

  // 右隣 (無ければ左隣) の同寸タイルと横合成。base寸法が一致し隙間なく接する場合のみ。
  const mergeTileHoriz = () => {
    const t = selTile();
    if (!t) return;
    commitCameraReflow();
    const b = baseOf(t);
    const same = (o) => o !== t && o.row === t.row && baseOf(o).rs === b.rs;
    let i = tiles.findIndex((o) => same(o) && o.col === t.col + b.cs);
    if (i < 0) i = tiles.findIndex((o) => same(o) && o.col + baseOf(o).cs === t.col);
    if (i < 0) return;
    const o = tiles[i];
    if (t.win != null && o.win != null && t.win !== o.win) return;
    t.win = t.win != null ? t.win : o.win;
    t.col = Math.min(t.col, o.col);
    b.cs += baseOf(o).cs;
    tiles.splice(i, 1);
    sel = tiles.indexOf(t);
    fitTile(t);
    syncSpots();
  };

  // ---- タイル↔窓 統合 (docs/atlas-tile-window.md) ----
  // 窓は必ずいずれかのタイルに属する。タイル矩形(base)が窓の配置を決める。
  const tileOfWin = (id) => tiles.find((t) => t.win === id) || null;

  // 窓付きタイルの矩形を窓配置(spots)へ写す。spots は全WS共有のため、
  // 別WSの窓の spot は保持したままにする (削除は detachWin が担う)。
  const syncSpots = () => {
    for (const t of tiles) {
      if (t.win == null) continue;
      const b = baseOf(t);
      spots[t.win] = { col: t.col, row: t.row, cs: b.cs, rs: b.rs };
    }
  };

  const nearestFreeTile = (col, row) => {
    let best = -1;
    let bestD = 1e9;
    tiles.forEach((t, i) => {
      if (t.win != null) return;
      const d = Math.abs(t.col - col) + Math.abs(t.row - row);
      if (d < bestD) {
        bestD = d;
        best = i;
      }
    });
    return best;
  };

  const nearestFreeCell = (col, row) => {
    let best = null;
    let bestD = 1e9;
    for (let r = 0; r < gridRows(); r++) {
      for (let c = 0; c < COLS; c++) {
        if (overlaps(c, r, 1, 1)) continue;
        const d = Math.abs(c - col) + Math.abs(r - row);
        if (d < bestD) {
          bestD = d;
          best = { col: c, row: r };
        }
      }
    }
    return best;
  };

  // 窓をタイルへ割り当てる。フォーカスタイルが空ならそこ、無ければ最寄り空き、
  // それも無ければ最寄り空きセルに1x1タイルを作って割り当てる。
  const assignTile = (id) => {
    if (tileOfWin(id)) return;
    commitCameraReflow();
    const cur = selTile();
    if (cur && cur.win == null) {
      cur.win = id;
      syncSpots();
      return;
    }
    const fi = nearestFreeTile(focusTile.col, focusTile.row);
    if (fi >= 0) {
      tiles[fi].win = id;
      sel = fi;
      syncSpots();
      return;
    }
    const cell = nearestFreeCell(focusTile.col, focusTile.row);
    if (cell) {
      const t = { col: cell.col, row: cell.row, cs: 1, rs: 1, win: id, base: { cs: 1, rs: 1 } };
      tiles.push(t);
      sel = tiles.indexOf(t);
      syncSpots();
    }
  };

  const detachWin = (id) => {
    const t = tileOfWin(id);
    if (t) t.win = null;
    delete spots[id];
  };

  // 選択タイルの窓へキーボードフォーカスを合わせる (空きタイルなら解除)。
  const focusSel = () => {
    const t = selTile();
    if (t && t.win != null) Nexus.focus(t.win);
    else Nexus.blur();
  };

  // タイルが他タイルと重なるか (リサイズ時の妥当性検査)。
  const overlapsTile = (t) => {
    const b = baseOf(t);
    return tiles.some((o) => {
      if (o === t) return false;
      const ob = baseOf(o);
      return t.col < o.col + ob.cs && o.col < t.col + b.cs && t.row < o.row + ob.rs && o.row < t.row + b.rs;
    });
  };

  // フォーカス中タイルを削除する。タイルが無ければ窓を閉じる (従来のQ動作)。
  const delTile = () => {
    const t = selTile();
    if (!t) {
      Nexus.closeActive();
      return;
    }
    commitCameraReflow();
    detachWin(t.win);
    tiles.splice(sel, 1);
    clampSel();
    syncSpots();
  };

  // タイルが現在の可視領域 (ビューポート) 内に収まっているか。
  const tileInView = (t) => {
    const b = baseOf(t);
    return (
      t.col >= cam.cx &&
      t.col + b.cs <= cam.cx + vw() &&
      t.row >= cam.cy &&
      t.row + b.rs <= cam.cy + vh()
    );
  };

  // フォーカスタイルが画面外にあるときだけ中央寄せする (端パン導入後の追従用)。
  const ensureSelVisible = () => {
    const t = selTile();
    if (t && !tileInView(t)) centerOnSel();
  };

  // 方向キーによるフォーカス移動 (無限キャンバス航行モデル)。
  //  - 通常: 可視領域内の最寄りタイルへフォーカス移動。カメラは動かさない。
  //  - 端: フォーカスタイルが押下方向の可視端に接しているときは、フォーカスは据え置きで
  //        ビューポートを (可視セル数−1) だけ押下方向へシフトする。先頭側に1セル分
  //        (=可視セル数−1) 新たに現れ、末尾側は同数が画面外へ出る。
  //        画面外にタイルがあっても端では常にパン優先。
  //  - 1x1表示・全体表示: 常に通常移動 (カメラはフォーカスへ追従)。
  const moveSel = (dx, dy) => {
    const t = selTile();
    if (!t) {
      if (tiles.length) sel = 0;
      focusSel();
      centerOnSel();
      return false;
    }
    const b = baseOf(t);
    const panMode = cam.z > 0 && (vw() > 1 || vh() > 1);
    const atEdge =
      dx > 0
        ? t.col + b.cs >= cam.cx + vw()
        : dx < 0
          ? t.col <= cam.cx
          : dy > 0
            ? t.row + b.rs >= cam.cy + vh()
            : t.row <= cam.cy;
    if (panMode && atEdge) {
      if (dx > 0) cam.cx += Math.max(1, vw() - b.cs);
      else if (dx < 0) cam.cx -= Math.max(1, vw() - b.cs);
      else if (dy > 0) cam.cy += Math.max(1, vh() - b.rs);
      else cam.cy -= Math.max(1, vh() - b.rs);
      clampCam();
      overviewSaved = null;
      reflow = false;
      reflowViewportTiles();
      return true;
    }
    const tcx = t.col + b.cs / 2;
    const tcy = t.row + b.rs / 2;
    let best = -1;
    let bestD = 1e9;
    tiles.forEach((o, i) => {
      if (o === t) return;
      const ob = baseOf(o);
      const ddx = o.col + ob.cs / 2 - tcx;
      const ddy = o.row + ob.rs / 2 - tcy;
      if (dx > 0 && ddx <= 0) return;
      if (dx < 0 && ddx >= 0) return;
      if (dy > 0 && ddy <= 0) return;
      if (dy < 0 && ddy >= 0) return;
      const d =
        dx !== 0 ? Math.abs(ddx) + Math.abs(ddy) * 2 : Math.abs(ddy) + Math.abs(ddx) * 2;
      if (d < bestD) {
        bestD = d;
        best = i;
      }
    });
    if (best >= 0) sel = best;
    focusSel();
    // 通常移動では中央寄せしない。1x1/全体、または目標が画面外のときだけ追従する。
    if (!panMode || (best >= 0 && !tileInView(tiles[best]))) centerOnSel();
    return false;
  };

  const occupied = (col, row, exceptId) => {
    return Object.entries(spots).some(([id, sp]) => {
      if (Number(id) === exceptId) return false;
      return col >= sp.col && col < sp.col + sp.cs && row >= sp.row && row < sp.row + sp.rs;
    });
  };

  const nearestFree = (ac, ar) => {
    const rows = gridRows();
    let best = null;
    let bestD = 1e9;
    for (let r = 0; r < rows; r++) {
      for (let c = 0; c < COLS; c++) {
        if (occupied(c, r, -1)) continue;
        const d = Math.abs(c - ac) + Math.abs(r - ar);
        if (d < bestD) {
          bestD = d;
          best = { col: c, row: r, cs: 1, rs: 1 };
        }
      }
    }
    return best || { col: 0, row: 0, cs: 1, rs: 1 };
  };

  // 意味分区: appId/titleで役割ゾーンへ。未知は可視優先の仮置き (auto)。
  const zoneOf = (appId, title) => {
    const s = `${appId || ""} ${title || ""}`;
    if (/foot|alacritty|kitty|terminal|wezterm|console/i.test(s)) return "term";
    if (/firefox|chrom|browser|safari/i.test(s)) return "browser";
    if (/chat|discord|slack|telegram|mail|thunderbird/i.test(s)) return "dock";
    if (/mpv|vlc|video|music|spotify|player/i.test(s)) return "stage";
    return "unknown";
  };
  const ZONE_ANCHOR = { term: [0, 0], browser: [4, 0], dock: [7, 0], stage: [3, 2] };

  const placeFor = (appId, title) => {
    const zone = zoneOf(appId, title);
    if (zone === "unknown") {
      const sp = nearestFree(focusTile.col, focusTile.row);
      sp.auto = true;
      return sp;
    }
    if (!occupied(focusTile.col, focusTile.row, -1)) {
      return { col: focusTile.col, row: focusTile.row, cs: 1, rs: 1, auto: false };
    }
    const [ac, ar] = ZONE_ANCHOR[zone];
    const sp = nearestFree(ac, Math.min(ar, gridRows() - 1));
    sp.auto = false;
    return sp;
  };

  // reflow=true: 次レイアウトで表示サイズにconfigureし直す (構造変化時)。
  // false: canvas維持でGPUスケール表示 (ズーム・パン・WS切替=光学ズーム)。
  let reflow = true;
  const applyWs = (i) => {
    curWs = (i + workspaces.length) % workspaces.length;
    const w = workspaces[curWs];
    cam.cx = w.cx;
    cam.cy = w.cy;
    cam.z = Math.max(0, Math.min(ZMAX, w.z ?? ZMAX));
    clampCam();
    focusTile.col = cam.cx;
    focusTile.row = cam.cy;
    tiles = w.tiles || (w.tiles = []);
    sel = w.sel ?? -1;
    clampSel();
    overviewSaved = null;
    // 保存されたズーム段に合わせて各タイルを表示領域へ収める
    applyTilesFit();
    syncSpots();
  };

  centerCam();

  const enterWs = (i) => {
    if (i < 0 || i >= workspaces.length) return;
    applyWs(i);
    mode = "ws";
    menuSel = curWs;
  };

  const toMenu = () => {
    mode = "menu";
    menuSel = curWs;
  };

  const nowHHMM = () => {
    const d = new Date(Date.now() + 9 * 3600 * 1000);
    const p = (n) => String(n).padStart(2, "0");
    return `${p(d.getUTCHours())}:${p(d.getUTCMinutes())}`;
  };

  // ---- 描画 (センタータイル=メニュー / 作業空間バー) ----
  const ROW_H = 72;
  const HEADER_H = 180;
  let lastGrid = "";

  let lastOverlayMode = "";
  // 直近にMarksを登録したときのカメラ。カメラ移動時に前フレーム位置へ戻すための
  // 変換 (affine) を Rust に渡し、全タイルをまとめて補間させる。
  let marksCam = null;
  const updateOverlay = () => {
    const out = Nexus.output();
    // モード切替時のみオーバーレイON/OFFを切り替える (作業空間では非表示)
    if (mode !== lastOverlayMode) {
      lastOverlayMode = mode;
      Nexus.configure({ overlay: mode === "menu" });
    }
    if (mode === "menu") {
      updateMenu(out);
    } else {
      updateBar(out);
    }
    // 方眼+市松: 作業空間のみ (タイル割を薄表示)。メニューでは消す
    const gridKey = `${mode}:${out.w}x${out.h}:${cam.z}`;
    if (gridKey !== lastGrid) {
      lastGrid = gridKey;
      if (mode === "ws" && out.w > 100) {
        Nexus.configure({
          grid: {
            show: true,
            stepX: Math.max(20, Math.round(out.w / vw())),
            stepY: Math.max(20, Math.round(out.h / vh())),
            color: "#ffffff", alpha: 0.16,
            fill: "#4a5fb0", fillAlpha: 0.22,
          },
        });
      } else {
        Nexus.configure({ grid: { show: false, step: 0 } });
      }
    }
  };

  // センタータイル: シンプルな中央メニュー (行確定でMarksと一致)。
  // 要素は名前・時刻・選択のみに絞る。
  const updateMenu = (out) => {
    const row = (inner, sel, color) =>
      `<div style="display:flex;flex-direction:row;align-items:center;gap:14px;margin:0 140px;padding:0 22px;height:${ROW_H}px;background:${sel ? "#2a3358" : "#0d1122aa"};border-radius:14px;color:${color};font-size:22px">` +
      `<span>${sel ? "▶" : " "} ${inner}</span></div>`;
    const rows = workspaces
      .map((w, i) => row(`[${i + 1}] ${w.name}`, i === menuSel, "#e8ecf8"))
      .join("");
    const ni = workspaces.length;
    const newRow = row("+ New Workspace", menuSel === ni, "#9fe6a0");
    const html =
      `<div style="display:flex;flex-direction:column;width:100%;height:100%">` +
      `<div style="display:flex;flex-direction:column;align-items:center;justify-content:center;height:${HEADER_H}px">` +
      `<span style="color:#e8ecf8;font-size:48px">⬢ Nexus</span>` +
      `<span style="color:#9aa3c0;font-size:26px">${nowHHMM()}</span></div>` +
      rows + newRow +
      `<div style="display:flex;flex-direction:row;align-items:center;justify-content:center;margin:14px;color:#9aa3c0;font-size:14px">` +
      `<span>M open · N new · D delete</span></div>` +
      `</div>`;
    Nexus.setOverlay(html);

    // Marks: 行と1対1 (header分オフセット)。クリックで入室・作成
    const marks = [];
    workspaces.forEach((w, i) => {
      marks.push({
        x: 140, y: HEADER_H + i * ROW_H, w: Math.max(10, out.w - 280), h: ROW_H,
        name: `menu:ws:${i}`,
      });
    });
    marks.push({
      x: 140, y: HEADER_H + ni * ROW_H, w: Math.max(10, out.w - 280), h: ROW_H,
      border: "#9fe6a0", border_width: 2, name: "menu:new",
    });
    Nexus.setMarks(marks);
    marksCam = null;
  };

  // 作業空間ではバー非表示。タイル基盤を描く。
  // - タイルが無ければ何も出さない (WSを開いた直後はタイル非表示)
  // - 空きタイルのみ不透明クリーム色で塗る (窓が重なるタイルは塗らない)
  // - フォーカス中タイルは青枠で示す
  const updateBar = (out) => {
    Nexus.configure({ overlay: false });
    // 出力サイズ確定前はMarksに触らない (空表で上書きしない)
    if (out.w < 100 || out.h < 100) return;
    if (tiles.length === 0) {
      Nexus.setMarks([]);
      marksCam = null;
      return;
    }
    const wins = Nexus.windows();
    const cw = out.w / vw();
    const ch = out.h / vh();
    const marks = [];
    tiles.forEach((t, ti) => {
      const c0 = Math.max(t.col, cam.cx);
      const c1 = Math.min(t.col + t.cs, cam.cx + vw());
      const r0 = Math.max(t.row, cam.cy);
      const r1 = Math.min(t.row + t.rs, cam.cy + vh());
      if (c0 >= c1 || r0 >= r1) return;
      // 窓と同じ形にする: 配置矩形を余白ぶん内側へ寄せ、角を窓と同じ半径で丸める
      const x = Math.round((c0 - cam.cx) * cw) + WIN_MARGIN;
      const y = Math.round((r0 - cam.cy) * ch) + WIN_MARGIN;
      const w = Math.round((c1 - c0) * cw) - WIN_MARGIN * 2;
      const h = Math.round((r1 - r0) * ch) - WIN_MARGIN * 2;
      if (w < 10 || h < 10 || x >= out.w || y >= out.h || x + w <= 0 || y + h <= 0) return;
      const m = {
        x: Math.max(0, x),
        y: Math.max(0, y),
        w: Math.min(w, out.w - Math.max(0, x)),
        h: Math.min(h, out.h - Math.max(0, y)),
        radius: WIN_RADIUS,
        name: "tile:" + ti,
      };
      const covered = Object.entries(spots).some(([id, sp]) => {
        // 非表示 (メニュー等) の窓は無視する
        const win = wins.find((w) => String(w.id) === id);
        if (win && win.hidden) return false;
        return (
          sp.col < t.col + t.cs &&
          sp.col + (sp.cs || 1) > t.col &&
          sp.row < t.row + t.rs &&
          sp.row + (sp.rs || 1) > t.row
        );
      });
      if (!covered) {
        m.fill = "#f3ebe0";
        m.fill_alpha = 1.0;
      }
      if (ti === sel) {
        m.border = "#6ea8ff";
        m.border_width = 3;
      }
      if (m.fill || m.border || m.name) marks.push(m);
    });
    // 前回Marks登録時からのカメラ変化をアフィン変換にして渡す (全タイル一括補間)。
    // 単位変換 (移動なし) やカメラ未確定のときは渡さずスナップさせる。
    let camera = null;
    if (marksCam && marksCam.ow === out.w && marksCam.oh === out.h) {
      const sx = cw / (marksCam.ow / marksCam.vw);
      const sy = ch / (marksCam.oh / marksCam.vh);
      camera = {
        sx,
        sy,
        tx: (marksCam.cx - cam.cx) * cw + WIN_MARGIN * (1 - sx),
        ty: (marksCam.cy - cam.cy) * ch + WIN_MARGIN * (1 - sy),
        tw: 2 * WIN_MARGIN * (sx - 1),
        th: 2 * WIN_MARGIN * (sy - 1),
      };
    }
    marksCam = { cx: cam.cx, cy: cam.cy, vw: vw(), vh: vh(), ow: out.w, oh: out.h };
    Nexus.setMarks(marks, camera ? { camera } : undefined);
  };

  // フォーカス窓 ↔ 選択タイル を同期する (フォーカス統合)。
  Nexus.on("window-focused", (e) => {
    const ti = tiles.findIndex((t) => t.win === e.id);
    if (mode === "ws" && ti >= 0) {
      if (ti !== sel) {
        sel = ti;
        saveWs();
      }
      // 画面外のタイルへフォーカスが移った時だけ追従する (通常は動かさない)
      ensureSelVisible();
    }
    if (mode === "ws") updateOverlay();
  });

  // Marksクリック: メニュー行→入室・作成 / タイル→選択＋窓フォーカス
  Nexus.on("mark", (e) => {
    if (mode === "ws") {
      const tm = /^tile:(\d+)$/.exec(e.name || "");
      if (tm) {
        const i = Number(tm[1]);
        if (i >= 0 && i < tiles.length) {
          sel = i;
          focusSel();
          ensureSelVisible();
          updateOverlay();
          Nexus.relayout();
        }
        return;
      }
    }
    const m = /^menu:ws:(\d+)$/.exec(e.name || "");
    if (m) {
      const i = Number(m[1]);
      if (i >= 0 && i < workspaces.length) {
        reflow = false;
        enterWs(i);
        updateOverlay();
        Nexus.relayout();
      }
      return;
    }
    if (e.name === "menu:new" && mode === "menu") {
      createWs();
    }
    updateOverlay();
    Nexus.relayout();
  });

  // 新規WSはグリッド中央の単一セルから始める (タイルは未作成=非表示)
  let overviewSaved = null;

  const createWs = () => {
    const n = workspaces.length + 1;
    const ws = {
      name: `ws${n}`,
      cx: Math.floor((COLS - 1) / 2),
      cy: Math.floor((ROWS - 1) / 2),
      z: ZMAX,
      tiles: [],
      sel: -1,
    };
    workspaces.push(ws);
    overviewSaved = null;
    enterWs(workspaces.length - 1);
  };

  // 時刻の生更新 (20秒毎。内容不変時はcompositor側で再描画スキップ)
  (async () => {
    for (;;) {
      await Nexus.sleep(20000);
      updateOverlay();
    }
  })();

  // ネスト時はCtrl+Alt (実機では ["logo"] 置換でSuper運用)。
  // XKBコード: T=28 Enter=36 Q=24 M=58 N=57 W=25 D=40 O=32 G=42
  // h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35 \=51 R=27
  // 矢印: Left=113 Right=114 Up=111 Down=116
  // (コードが合わない場合はログの hotkey candidate: code=N で実測すること)
  await Nexus.setKeybinds([
    { mods: ["ctrl", "alt"], code: 28, action: "spawn:foot" },
    // Enter: タイルを1つ追加 (連続実行しない)
    { mods: ["ctrl", "alt"], code: 36, action: "emit:tile-add", repeat: false },
    // Q: フォーカス中タイルを削除 (タイルが無ければ窓を閉じる)
    { mods: ["ctrl", "alt"], code: 24, action: "emit:tile-del", repeat: false },
    { mods: ["ctrl", "alt"], code: 58, action: "emit:menu" },
    { mods: ["ctrl", "alt"], code: 20, action: "emit:zoom-out" },
    { mods: ["ctrl", "alt"], code: 21, action: "emit:zoom-in" },
    { mods: ["ctrl", "alt"], code: 32, action: "emit:overview" },
    { mods: ["ctrl", "alt"], code: 42, action: "emit:overview" },
    { mods: ["ctrl", "alt"], code: 43, action: "emit:pan-left" },
    { mods: ["ctrl", "alt"], code: 44, action: "emit:pan-down" },
    { mods: ["ctrl", "alt"], code: 45, action: "emit:pan-up" },
    { mods: ["ctrl", "alt"], code: 46, action: "emit:pan-right" },
    { mods: ["ctrl", "alt", "shift"], code: 46, action: "emit:grow-w" },
    { mods: ["ctrl", "alt", "shift"], code: 43, action: "emit:shrink-w" },
    { mods: ["ctrl", "alt", "shift"], code: 44, action: "emit:grow-h" },
    { mods: ["ctrl", "alt", "shift"], code: 45, action: "emit:shrink-h" },
    // タイルのフォーカス移動 (長押しで連続)
    { mods: ["ctrl", "alt"], code: 113, action: "emit:tile-left" },
    { mods: ["ctrl", "alt"], code: 114, action: "emit:tile-right" },
    { mods: ["ctrl", "alt"], code: 111, action: "emit:tile-up" },
    { mods: ["ctrl", "alt"], code: 116, action: "emit:tile-down" },
    // 分割(\\)と合成([=縦 ]=横)
    { mods: ["ctrl", "alt"], code: 51, action: "emit:tile-split", repeat: false },
    { mods: ["ctrl", "alt"], code: 34, action: "emit:tile-merge-v", repeat: false },
    { mods: ["ctrl", "alt"], code: 35, action: "emit:tile-merge-h", repeat: false },
    // カメラ・リフロー (パンで切れたタイルの可視部分化と復元) のON/OFF
    { mods: ["ctrl", "alt", "shift"], code: 27, action: "emit:tile-reflow-toggle", repeat: false },
    { mods: ["ctrl", "alt"], code: 10, action: "emit:ws-1" },
    { mods: ["ctrl", "alt"], code: 11, action: "emit:ws-2" },
    { mods: ["ctrl", "alt"], code: 12, action: "emit:ws-3" },
    { mods: ["ctrl", "alt"], code: 13, action: "emit:ws-4" },
    { mods: ["ctrl", "alt"], code: 57, action: "emit:ws-new" },
    { mods: ["ctrl", "alt"], code: 25, action: "emit:ws-del" },
    { mods: ["ctrl", "alt"], code: 40, action: "emit:menu-del" },
  ]);

  await Nexus.configure({
    animations: {
      duration: 220, easing: "cubic-out", fade: true, slide: true,
      // 拡大縮小 (ズーム・リサイズ) 専用。enabled:false で即時切替
      zoom: { enabled: true, duration: 260, easing: "cubic-out" },
      // カメラ移動時のタイル基盤アニメ品質:
      //   "low"=即時 / "medium"=拡縮 (軽量) / "high"=毎フレーム生成 (滑らか)
      marks: "medium",
    },
    // タイル内に窓余白を付け、下のタイル基盤を見せる。名前欄は出さない
    window: { margin: WIN_MARGIN, titlebar: false },
    // 窓の角丸半径 (タイル基盤もこの値で揃える)
    effects: { radius: WIN_RADIUS },
  });

  const activeSpot = () => {
    const wins = Nexus.windows();
    const a = wins.find((w) => w.active);
    return a ? { id: a.id, sp: spots[a.id] } : null;
  };

  // メニューでは起動・配置操作を受け付けない (作業空間の作成・選択のみ)
  Nexus.on("key", (e) => {
    console.log(`[atlas] key=${e.name} mode=${mode} cam=(${cam.cx},${cam.cy})${vw()}x${vh()}`);
    if (mode === "menu") {
      switch (e.name) {
        case "menu":
          if (menuSel >= workspaces.length) createWs();
          else enterWs(menuSel);
          break;
        case "ws-next": menuSel = (menuSel + 1) % (workspaces.length + 1); break;
        case "ws-prev": menuSel = (menuSel + workspaces.length) % (workspaces.length + 1); break;
      case "ws-1": case "ws-2": case "ws-3": case "ws-4": {
        reflow = false;
        const i = Number(e.name.slice(3)) - 1;
        if (i < workspaces.length) enterWs(i);
        break;
      }
        case "ws-new": createWs(); break;
        case "ws-del": case "menu-del": {
          const target = Math.min(menuSel, workspaces.length - 1);
          if (workspaces.length > 1 && target < workspaces.length) {
            workspaces.splice(target, 1);
            curWs = Math.min(curWs, workspaces.length - 1);
            menuSel = Math.min(menuSel, workspaces.length);
          }
          break;
        }
        default:
          return;
      }
      updateOverlay();
      Nexus.relayout();
      return;
    }
    // 作業空間モード
    let panned = false;
    switch (e.name) {
      case "menu": {
        workspaces[curWs].cx = cam.cx;
        workspaces[curWs].cy = cam.cy;
        workspaces[curWs].z = cam.z;
        saveWs();
        overviewSaved = null;
        mode = "menu";
        menuSel = curWs;
        break;
      }
      case "zoom-out": {
        overviewSaved = null;
        reflow = false;
        if (cam.z > 0) cam.z--;
        // 縮小: 各タイルを本来の大きさへ戻し、フォーカスタイル中心に表示
        applyTilesFit();
        centerOnSel();
        break;
      }
      case "zoom-in": {
        overviewSaved = null;
        reflow = false;
        if (cam.z < ZMAX) cam.z++;
        // 拡大: 各タイルを表示領域に収める (元サイズはbaseに保持)
        applyTilesFit();
        centerOnSel();
        break;
      }
      case "overview":
        // 単一セル⇔グリッド全体をトグル (2回目で元の単セルに戻る)
        if (overviewSaved) {
          cam.cx = overviewSaved.cx;
          cam.cy = overviewSaved.cy;
          cam.z = overviewSaved.z;
          overviewSaved = null;
        } else {
          overviewSaved = { cx: cam.cx, cy: cam.cy, z: cam.z };
          cam.cx = 0;
          cam.cy = 0;
          cam.z = 0;
        }
        applyTilesFit();
        reflow = false;
        break;
      case "pan-left": overviewSaved = null; reflow = false; cam.cx--; panned = true; break;
      case "pan-right": overviewSaved = null; reflow = false; cam.cx++; panned = true; break;
      case "pan-up": overviewSaved = null; reflow = false; cam.cy--; panned = true; break;
      case "pan-down": overviewSaved = null; reflow = false; cam.cy++; panned = true; break;
      // ---- タイル編集 ----
      case "tile-add":
        addTile();
        clampSel();
        break;
      case "tile-del":
        delTile();
        break;
      case "tile-left": panned = moveSel(-1, 0) || panned; break;
      case "tile-right": panned = moveSel(1, 0) || panned; break;
      case "tile-up": panned = moveSel(0, -1) || panned; break;
      case "tile-down": panned = moveSel(0, 1) || panned; break;
      case "tile-reflow-toggle": {
        cameraReflow = !cameraReflow;
        if (cameraReflow) reflowViewportTiles();
        else {
          restoreCameraReflow(true);
          syncSpots();
        }
        console.log(`[atlas] camera-reflow ${cameraReflow ? "on" : "off"}`);
        break;
      }
      case "tile-split":
        splitTile();
        clampSel();
        break;
      case "tile-merge-v":
        mergeTileVert();
        clampSel();
        break;
      case "tile-merge-h":
        mergeTileHoriz();
        clampSel();
        break;
      case "ws-next": overviewSaved = null; reflow = false; applyWs(curWs + 1); break;
      case "ws-prev": overviewSaved = null; reflow = false; applyWs(curWs - 1); break;
      case "ws-new": createWs(); break;
      case "ws-del": {
        overviewSaved = null;
        if (workspaces.length > 1) {
          workspaces.splice(curWs, 1);
          applyWs(Math.min(curWs, workspaces.length - 1));
        }
        break;
      }
      case "ws-1": case "ws-2": case "ws-3": case "ws-4": {
        overviewSaved = null;
        reflow = false;
        const i = Number(e.name.slice(3)) - 1;
        if (i < workspaces.length) applyWs(i);
        break;
      }
      case "grow-w": case "shrink-w": case "grow-h": case "shrink-h": {
        reflow = true;
        commitCameraReflow();
        const t = selTile();
        if (t) {
          const b = baseOf(t);
          const rows = gridRows();
          const pc = b.cs;
          const pr = b.rs;
          if (e.name === "grow-w") b.cs = Math.min(COLS - t.col, b.cs + 1);
          if (e.name === "shrink-w") b.cs = Math.max(1, b.cs - 1);
          if (e.name === "grow-h") b.rs = Math.min(rows - t.row, b.rs + 1);
          if (e.name === "shrink-h") b.rs = Math.max(1, b.rs - 1);
          if (overlapsTile(t)) {
            b.cs = pc;
            b.rs = pr;
          } else {
            fitTile(t);
            syncSpots();
          }
        }
        break;
      }
      default:
        return;
    }
    clampCam();
    // パン時: 可視域からはみ出すタイルを可視部分へ (元のカメラで復元)
    if (panned) reflowViewportTiles();
    // 作業空間のカメラ・タイルを保存する
    workspaces[curWs].cx = cam.cx;
    workspaces[curWs].cy = cam.cy;
    workspaces[curWs].z = cam.z;
    saveWs();
    updateOverlay();
    Nexus.relayout();
  });

  // 新規窓はタイルへ割り当てる (フォーカスタイル優先、無ければ最寄り空き/新規タイル)。
  Nexus.on("window-opened", (e) => {
    assignTile(e.id);
    reflow = true;
    updateOverlay();
  });

  Nexus.on("window-closed", (e) => {
    detachWin(e.id);
    updateOverlay();
  });

  // title/appId確定時: タイル所属は変えない (配置はタイルが決める)。
  Nexus.on("window-updated", () => {
    updateOverlay();
  });

  // Ctrl+Alt+左ドラッグの終了: 離した位置のタイルへ窓を移す (占有なら交換)。
  Nexus.on("window-drag-drop", (e) => {
    const out = Nexus.output();
    if (!out || out.w < 100 || out.h < 100) return;
    commitCameraReflow();
    const cw = out.w / vw();
    const ch = out.h / vh();
    const col = Math.max(0, Math.min(COLS - 1, cam.cx + Math.floor(e.x / cw)));
    const row = Math.max(0, Math.min(gridRows() - 1, cam.cy + Math.floor(e.y / ch)));
    const src = tileOfWin(e.id);
    const dst = tiles.find(
      (t) =>
        col >= t.col &&
        col < t.col + baseOf(t).cs &&
        row >= t.row &&
        row < t.row + baseOf(t).rs,
    );
    if (dst && dst !== src) {
      const other = dst.win;
      dst.win = e.id;
      if (src) src.win = other;
    } else if (!dst && !overlaps(col, row, 1, 1)) {
      const sb = src ? baseOf(src) : null;
      if (src && sb.cs === 1 && sb.rs === 1) {
        src.col = col;
        src.row = row;
      } else {
        detachWin(e.id);
        const t = { col, row, cs: 1, rs: 1, win: e.id, base: { cs: 1, rs: 1 } };
        tiles.push(t);
        sel = tiles.indexOf(t);
      }
    }
    reflow = true;
    syncSpots();
    updateOverlay();
    Nexus.relayout();
  });

  globalThis.__nexus_on_layout = (windows, output) => {
    // メニュー中は全窓を除外する (アプリ操作不可)
    if (mode === "menu") {
      return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true }));
    }
    const rows = gridRows();
    const vc = vw();
    const vr = vh();
    const cw = output.w / vc;
    const ch = output.h / vr;
    // 光学ズーム: ズームアウト中はcanvas=単セル全画面相当を維持し表示だけ縮小。
    // 構造変化 (reflow) 時・単一セル表示は表示サイズでconfigureする。
    const zoomed = vw() > 1 || vh() > 1;
    const out = windows.map((w) => {
      let sp = spots[w.id];
      if (!sp) {
        assignTile(w.id);
        sp = spots[w.id];
      }
      if (!sp) return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      // グリッド外にはみ出す割当は収める
      sp.col = Math.max(0, Math.min(COLS - 1, sp.col));
      sp.row = Math.max(0, Math.min(rows - 1, sp.row));
      sp.cs = Math.max(1, Math.min(COLS - sp.col, sp.cs));
      sp.rs = Math.max(1, Math.min(rows - sp.row, sp.rs));
      if (w.active) {
        focusTile.col = sp.col;
        focusTile.row = sp.row;
      }
      // 光学ズーム: ズームアウト中はcanvas=単セル全画面相当を維持し表示だけ縮小。
      // フォーカスタイルは reflow (読める)。ただし全体表示 (cam.z=0) では全タイル光学。
      const useBuf = zoomed && !reflow && (!w.active || cam.z === 0);
      const c0 = Math.max(sp.col, cam.cx);
      const c1 = Math.min(sp.col + sp.cs, cam.cx + vc);
      const r0 = Math.max(sp.row, cam.cy);
      const r1 = Math.min(sp.row + sp.rs, cam.cy + vr);
      if (c0 >= c1 || r0 >= r1) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      const dw = Math.max(50, Math.round((c1 - c0) * cw));
      const dh = Math.max(50, Math.round((r1 - r0) * ch));
      const p = {
        id: w.id,
        x: Math.round((c0 - cam.cx) * cw),
        y: Math.round((r0 - cam.cy) * ch),
        w: dw,
        h: dh,
        z: w.active ? 1 : 0,
      };
      if (useBuf) {
        // 単セル全画面相当をcanvasに (結合タイルはスパン倍)
        p.bufW = Math.max(50, Math.round(sp.cs * output.w));
        p.bufH = Math.max(50, Math.round(sp.rs * output.h));
      }
      return p;
    });
    reflow = true;
    return out;
  };

  globalThis.__nexus_on_transition = (kind) => {
    if (kind === "open") return { duration: 300, fade: true, slide: true };
    // 拡大縮小は animations.zoom の設定に任せる (上書きしない)
    if (kind === "zoom") return {};
    return { duration: 200, fade: false, slide: true };
  };

  updateOverlay();
  console.log("[atlas] ready (menu + workspaces)");
})();
