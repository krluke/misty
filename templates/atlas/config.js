// Atlas: タイル・ワークスペース (メニュー制)。
// NEXUS_TEMPLATE=atlas cargo run   (または既定テンプレート)
//
// 考え方 (ゲームのメニュー画面方式):
// - 起動直後はセンタータイル=メニュー画面。アプリ起動はできない。
//   できるのはWorkspace (作業空間) の作成・選択のみ
// - メニューで行を選んでワークスペースに入ると、Niri的な
//   グリッド内自由配置の体験が始まる
// - グリッド寸法は画面アスペクト比に従う (COLSxROWS、セルは正方形に近い)
// - Mキー (Ctrl+Alt+M) でメニュー⇔作業空間を往復する
// - タイル (作業空間のみ): Enter=端末タイルを追加 (foot) / Q=削除 / ←→↑↓=フォーカス移動 /
//   \=長辺分割 / [=縦合成 ]=横合成 (フォーカス側が残り相手端末は閉じる) /
//   -+ または Ctrl+Alt+スクロールでズーム。
//   WS入場直後は非表示。全体表示 (Ctrl+Alt+O) 中はEnter無効。
//   ズーム段は 1→2→3→4→8 セル。ズームでタイルは表示領域に追従
//   (2x2表示の縦長1x2→単一セルで1x1→縮小で1x2へ復帰)
//   ズームのたびフォーカスタイルを画面中央に表示する。
//   ←→↑↓ は無限キャンバス航行: 可視領域内をフォーカス移動し、フォーカスタイルが
//   押下方向の可視端に接していると、フォーカスは据え置きでビューポートを
//   (可視セル数−1) だけ押下方向へシフトする。画面外にタイルがあっても端はパン優先。
//   1x1表示・全体表示は通常移動 (カメラはフォーカスへ追従)。
//   画面外へ出る/から入るタイルもMarksに残し、カメラ移動のアフィン補間で滑らかに
//   スライドさせる (可視部分への即時クリップはしない)。
//   拡大縮小は animations.zoom で時間・easing を設定できる。
//   Qはタイルが無ければ従来どおり最前面の窓を閉じる
//   標準ではタイルは端末そのもの (基盤・方眼・アニメは無し)。端末が閉じればタイルも消える。
//   タイリング確認は NEXUS_TILES_ONLY=1 (全タイル追加が空タイル・方眼/演出あり)。
//   そのモードでは Ctrl+Alt+Shift+Enter で空タイルを1つ追加できる。
// - Ctrl+Alt+A: アプリランチャー (外部 wofi --show drun) を起動。
// - フロート窓 (ダイアログ等) はタイルに載せず、Rustのfloat矩形で表示する。
// - 全画面/最大化の窓は出力全体を専有する (タイル配置より優先)。
// - Ctrl+Alt+左ドラッグ: 窓を掴んで離した位置のセルへスナップ (window-drag-drop)
// - 窓はタイルの「中身」。窓を開くとフォーカスタイル(無ければ最寄り空き)へ割当て、
//   フォーカス移動・タイルクリックで窓フォーカスも追従する (Tiles↔Windows 統合)
// - 実機では NEXUS_SUPER=1 で Super 運用に切替 (既定はネスト用 Ctrl+Alt)。
//
// XKBコード (evdev+8)。T=28 A=38 Enter=36 Q=24 M=58 N=57 W=25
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
  // 標準: タイルを追加すると端末 (既定 foot) を起動してそのタイルに載せる。
  // タイリングだけを確認したいときは NEXUS_TILES_ONLY=1 で起動すると
  // 従来どおり空タイルのみになる。個別に空タイルを足すには Ctrl+Alt+Shift+Enter。
  const TILE_ONLY = Nexus.env("NEXUS_TILES_ONLY") === "1";
  const TILE_TERM = Nexus.env("NEXUS_TILE_TERM") || "foot";
  // 実機では NEXUS_SUPER=1 で Super 運用 (ネスト時は既定の Ctrl+Alt)。
  const SUPER = Nexus.env("NEXUS_SUPER") === "1";
  const MOD1 = SUPER ? ["logo"] : ["ctrl", "alt"];
  const MOD2 = SUPER ? ["logo", "shift"] : ["ctrl", "alt", "shift"];
  // ヒント表示用の修飾キー名 (実機=Super / ネスト=Ctrl+Alt)。
  const MODLABEL = SUPER ? "Super" : "Ctrl+Alt";
  // 視差効果を減らす設定 (NEXUS_REDUCE_MOTION=1) ならアニメを切る。
  const REDUCE = Nexus.reducedMotion();

  const gridRows = () => ROWS;

  const cam = { cx: 3, cy: 3, z: ZMAX };
  const spots = {}; // id -> {col,row,cs,rs,auto?} 窓の仮配置。タイルがあればタイルに従う
  // タイル: グリッド上の矩形 {col,row,cs,rs}。WSごとに保持する。
  // タイルはアプリを載せる枠で、WSを開いた直後は空 (何も表示しない)。
  const workspaces = [{ name: "home", cx: 3, cy: 3, z: ZMAX, tiles: [], sel: -1 }];
  let curWs = 0;
  let tiles = workspaces[0].tiles;
  let sel = -1;
  // mode: "menu" (センタータイル) | "ws" (作業空間)
  let mode = "menu";
  let menuSel = 0;
  const focusTile = { col: 0, row: 0 };
  // 閉じている途中の窓 (再割当されて一瞬別サイズで出るのを防ぐ)。
  const closing = new Set();
  // 分割で出来た空き区画へ載せる端末 (フォーカス/カメラは元の端末に留める)。
  let pendingFill = null;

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
  // 単一セル表示: そのセルに1x1。空の可視領域: 最初の空き列へ縦タイル。
  // それ以外: 可視領域の占有 bbox の短い辺を1マス伸ばし、もう一方の辺は
  //   bbox の長さに合わせる (同寸なら下へ)。例: 左上1x1 → 下1x1 → 右1x2 と
  //   正方形に近づく。上2マスが埋まっていれば下へ2x1。伸ばせない不整形な
  //   配置では最初の空きセルへ縦タイル。
  const addTile = () => {
    // 全体表示 (グリッド全体) ではタイルを生成しない
    if (cam.z === 0) return;
    const vx0 = cam.cx, vy0 = cam.cy;
    const vx1 = cam.cx + vw() - 1, vy1 = cam.cy + vh() - 1;
    if (vw() === 1 && vh() === 1) {
      if (!overlaps(vx0, vy0, 1, 1)) {
        tiles.push({ col: vx0, row: vy0, cs: 1, rs: 1, win: null, base: { cs: 1, rs: 1 } });
      }
      sel = tiles.length - 1;
      return;
    }

    // 可視領域を列優先で走査し、最初の空きセルから下方向へ伸ばす
    const fillFirstFree = () => {
      for (let c = vx0; c <= vx1; c++) {
        for (let r = vy0; r <= vy1; r++) {
          if (overlaps(c, r, 1, 1)) continue;
          let rs = 1;
          while (r + rs <= vy1 && !overlaps(c, r + rs, 1, 1)) rs++;
          tiles.push({ col: c, row: r, cs: 1, rs, win: null, base: { cs: 1, rs } });
          sel = tiles.length - 1;
          return;
        }
      }
    };

    if (tiles.length === 0) {
      fillFirstFree();
      return;
    }

    // 可視領域内の占有 bbox (可視外のタイルは除外)
    let bx0 = Infinity, by0 = Infinity, bx1 = -Infinity, by1 = -Infinity;
    for (const t of tiles) {
      const b = baseOf(t);
      const x0 = Math.max(t.col, vx0), x1 = Math.min(t.col + b.cs - 1, vx1);
      const y0 = Math.max(t.row, vy0), y1 = Math.min(t.row + b.rs - 1, vy1);
      if (x0 > x1 || y0 > y1) continue;
      bx0 = Math.min(bx0, x0);
      by0 = Math.min(by0, y0);
      bx1 = Math.max(bx1, x1);
      by1 = Math.max(by1, y1);
    }
    if (bx0 === Infinity) {
      fillFirstFree();
      return;
    }

    const push = (col, row, cs, rs) => {
      if (col < vx0 || row < vy0 || col + cs - 1 > vx1 || row + rs - 1 > vy1) return false;
      if (overlaps(col, row, cs, rs)) return false;
      tiles.push({ col, row, cs, rs, win: null, base: { cs, rs } });
      sel = tiles.length - 1;
      return true;
    };

    const bw = bx1 - bx0 + 1, bh = by1 - by0 + 1;
    // 短い辺を1マス伸ばす。同寸なら下→右の順。
    if (bw < bh) {
      if (push(bx1 + 1, by0, 1, bh)) return;
      if (push(bx0, by1 + 1, bw, 1)) return;
    } else {
      if (push(bx0, by1 + 1, bw, 1)) return;
      if (push(bx1 + 1, by0, 1, bh)) return;
    }
    fillFirstFree();
  };

  // タイルを1つ追加する。標準では端末を起動してそのタイルに載せる
  // (新しいタイルが出来たときだけ spawn する。NEXUS_TILES_ONLY=1 では追加のみ)。
  const addTileWithTerm = () => {
    const before = tiles.length;
    addTile();
    clampSel();
    if (!TILE_ONLY && tiles.length > before) Nexus.spawn(TILE_TERM);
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
    const b = baseOf(t);
    const same = (o) => o !== t && o.col === t.col && baseOf(o).cs === b.cs;
    let i = tiles.findIndex((o) => same(o) && o.row === t.row + b.rs);
    if (i < 0) i = tiles.findIndex((o) => same(o) && o.row + baseOf(o).rs === t.row);
    if (i < 0) return;
    const o = tiles[i];
    // 合成はフォーカス側が主役。相手側に端末があれば閉じる (標準)。
    if (o.win != null && o.win !== t.win) {
      if (t.win == null) {
        t.win = o.win;
      } else if (!TILE_ONLY) {
        closing.add(o.win);
        Nexus.close(o.win);
      } else {
        return;
      }
    }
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
    const b = baseOf(t);
    const same = (o) => o !== t && o.row === t.row && baseOf(o).rs === b.rs;
    let i = tiles.findIndex((o) => same(o) && o.col === t.col + b.cs);
    if (i < 0) i = tiles.findIndex((o) => same(o) && o.col + baseOf(o).cs === t.col);
    if (i < 0) return;
    const o = tiles[i];
    // 合成はフォーカス側が主役。相手側に端末があれば閉じる (標準)。
    if (o.win != null && o.win !== t.win) {
      if (t.win == null) {
        t.win = o.win;
      } else if (!TILE_ONLY) {
        closing.add(o.win);
        Nexus.close(o.win);
      } else {
        return;
      }
    }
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

  // 窓を所有するワークスペース。未所有は -1。
  // (窓は全WSで共有されるため、WS表示の可否判定に使う)
  const wsOfWin = (id) => {
    for (let i = 0; i < workspaces.length; i++) {
      const w = workspaces[i];
      if ((w.tiles || []).some((t) => t.win === id)) return i;
    }
    return -1;
  };

  // 窓が属するタイルの位置 {ws, idx}。無ければ null。
  const locateWin = (id) => {
    for (let i = 0; i < workspaces.length; i++) {
      const arr = workspaces[i].tiles || [];
      const idx = arr.findIndex((t) => t.win === id);
      if (idx >= 0) return { ws: i, idx };
    }
    return null;
  };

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
    if (closing.has(id)) return;
    // 既に別WS含めどこかのタイルへ所属していれば触らない。
    if (wsOfWin(id) >= 0) return;
    // 分割直後: できた空き区画へ載せ、フォーカスは元の端末へ戻す。
    if (pendingFill && pendingFill.tile.win == null) {
      pendingFill.tile.win = id;
      const fw = pendingFill.focusWin;
      pendingFill = null;
      syncSpots();
      if (fw != null) Nexus.focus(fw);
      return;
    }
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
    // 全WSを走査して所属を外す (別WSのタイルに居る場合も含む)。
    for (const w of workspaces) {
      const t = (w.tiles || []).find((t) => t.win === id);
      if (t) t.win = null;
    }
    delete spots[id];
  };

  // フロート化した窓をタイルから外す (標準では空きタイルを残さない)。
  const clearWinTiles = (id) => {
    for (const w of workspaces) {
      const arr = w.tiles || [];
      for (let i = arr.length - 1; i >= 0; i--) {
        if (arr[i].win === id) {
          arr[i].win = null;
          if (!TILE_ONLY) arr.splice(i, 1);
        }
      }
    }
    delete spots[id];
    clampSel();
    syncSpots();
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
    // タイルに載っている端末も閉じる (残すと再割当されて「消えない」ように見える)。
    // 閉じ終わるまでは closing で隠し、一瞬1セルで出るのを防ぐ。
    if (t.win != null) {
      closing.add(t.win);
      Nexus.close(t.win);
    }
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
  // 画面外へ出るタイルはMarksに残るため、カメラ移動のアフィン補間で滑らかに
  // 画面外へ/からスライドする (即時クリップはしない)。
  const moveSel = (dx, dy) => {
    const t = selTile();
    if (!t) {
      if (tiles.length) sel = 0;
      focusSel();
      centerOnSel();
      return;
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
      return;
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
    // 入室直後だけキー操作ヒント (戻り方含む) を数秒表示する。
    showWsHint();
  };

  const toMenu = () => {
    mode = "menu";
    menuSel = curWs;
  };

  // ---- メニュー (初期画面) ----
  // 白黒基調の最小ダッシュボード。日付/時刻/Workspace/システム状態だけを出す。
  const pad2 = (n) => String(n).padStart(2, "0");
  const WEEK = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
  const nowParts = () => {
    const d = new Date();
    return {
      time: `${pad2(d.getHours())}:${pad2(d.getMinutes())}`,
      date: `${d.getFullYear()}.${pad2(d.getMonth() + 1)}.${pad2(d.getDate())} ${WEEK[d.getDay()]}`,
    };
  };
  const esc = (s) =>
    String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

  // システム状態は5秒ごとに更新する。取得できない環境では「—」を出す。
  const sys = { cpu: null, mem: null, battery: null, network: null };
  let sysRefreshing = false;
  const refreshSystem = async () => {
    if (sysRefreshing) return;
    sysRefreshing = true;
    try {
      const [cpu, mem] = await Promise.all([Nexus.stats.cpu(), Nexus.stats.memory()]);
      sys.cpu = cpu;
      sys.mem = mem;
      if (typeof Nexus.stats.battery === "function") sys.battery = await Nexus.stats.battery();
      if (typeof Nexus.stats.network === "function") sys.network = await Nexus.stats.network();
    } catch (e) {
      // 取得失敗時は前回値を維持する (未取得は「—」)。
    } finally {
      sysRefreshing = false;
    }
    if (mode === "menu") updateOverlay();
  };

  const MENU = {
    padX: 48,
    padY: 28,
    headerH: 204,
    listGap: 20,
    footerH: 44,
    rowMax: 62,
    rowMin: 36,
    gap: 8,
    maxW: 760,
  };
  const menuLayout = (out, count) => {
    const w = Math.max(320, Math.min(MENU.maxW, out.w - MENU.padX * 2));
    const x = Math.round((out.w - w) / 2);
    const top = MENU.padY + MENU.headerH + MENU.listGap;
    const available = out.h - top - MENU.footerH - MENU.padY;
    const n = Math.max(1, count);
    const rowH = Math.max(
      MENU.rowMin,
      Math.min(MENU.rowMax, Math.floor((available - (n - 1) * MENU.gap) / n)),
    );
    return { x, w, top, rowH, gap: MENU.gap };
  };
  const statusPill = (label, value) =>
    `<div style="display:flex;flex-direction:row;align-items:center;gap:6px;padding:6px 10px;border:1px solid #2a2a2a;border-radius:999px;background:#0b0b0b;">` +
    `<span style="font-size:9px;letter-spacing:1px;color:#6f6f6f;">${label}</span>` +
    `<span style="font-size:11px;color:#ededed;">${value}</span></div>`;

  const menuRow = (index, label, selected, layout, isNew) => {
    const bg = selected ? "#f2f2f2" : "transparent";
    const fg = selected ? "#080808" : "#ededed";
    const dim = selected ? "#4a4a4a" : "#7a7a7a";
    const border = selected
      ? "1px solid #f2f2f2"
      : isNew
        ? "1px dashed #3a3a3a"
        : "1px solid #242424";
    const left = isNew
      ? `<span style="font-size:18px;color:${dim};">+</span>`
      : `<span style="font-size:11px;letter-spacing:1px;color:${dim};">${pad2(index + 1)}</span>`;
    const hint = selected ? "ENTER" : isNew ? "N" : "";
    return (
      `<div style="display:flex;flex-direction:row;align-items:center;justify-content:space-between;gap:16px;height:${layout.rowH}px;padding:0 20px;background:${bg};border:${border};border-radius:12px;">` +
      `<div style="display:flex;flex-direction:row;align-items:center;gap:16px;">${left}` +
      `<span style="font-size:${isNew ? 14 : 17}px;letter-spacing:${isNew ? 1 : 0}px;color:${fg};">${esc(label)}</span></div>` +
      `<span style="font-size:10px;letter-spacing:1px;color:${dim};">${hint}</span></div>`
    );
  };

  let lastMenuHtml = "";

  // 直近にMarksを登録したときのカメラ。カメラ移動時に前フレーム位置へ戻すための
  // 変換 (affine) を Rust に渡し、全タイルをまとめて補間させる。
  let marksCam = null;
  let lastGrid = "";
  let lastOverlayMode = "";
  // 直近にオーバーレイを表示すべき状態だったか (menu 以外でもヒント表示中は on)。
  let lastOverlayWant = false;
  // ワークスペース入室時にキーヒントを出す期限 (Date.now ミリ秒)。
  let wsHintUntil = 0;

  const wsHintHtml = () =>
    `<div style="position:fixed;left:0;right:0;bottom:28px;display:flex;justify-content:center;pointer-events:none">` +
    `<div style="background:#0b0b0bdd;color:#dcdcdc;padding:8px 16px;border-radius:10px;font-size:13px;letter-spacing:.5px;border:1px solid #333">` +
    `${MODLABEL}+M メニュー  ·  ${MODLABEL}+O 全体  ·  ${MODLABEL}+←↑↓→ 移動  ·  ${MODLABEL}+Enter 追加  ·  ${MODLABEL}+I 検査` +
    `</div></div>`;

  const updateOverlay = () => {
    const out = Nexus.output();
    // ワークスペース入室直後は操作ヒントを一時表示する (戻り方も明示)。
    const hint = mode === "ws" && Date.now() < wsHintUntil;
    const wantOverlay = mode === "menu" || hint;
    if (mode !== lastOverlayMode || wantOverlay !== lastOverlayWant) {
      lastOverlayMode = mode;
      lastOverlayWant = wantOverlay;
      Nexus.configure({ overlay: wantOverlay });
    }
    if (mode === "menu") {
      updateMenu(out);
    } else {
      // ヒント本文は showWsHint が一度だけ設定する (ここで setOverlay すると
      // 直後の updateBar の marks を上書きしてしまう)。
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
            color: "#ffffff", alpha: 0.14,
            fill: "#ffffff", fillAlpha: 0.06,
          },
        });
      } else {
        Nexus.configure({ grid: { show: false, step: 0 } });
      }
    }
  };

  // ワークスペース入室時に操作ヒントを数秒表示する。
  const showWsHint = () => {
    wsHintUntil = Date.now() + 2600;
    // 先に本文を設定し、その後 updateOverlay で marks (空タイル塗り) を上書きさせる。
    Nexus.setOverlay(wsHintHtml());
    const off = Nexus.onFrame(() => {
      if (Date.now() >= wsHintUntil) {
        off();
        updateOverlay();
      }
    });
    updateOverlay();
  };

  // 初期画面。行の位置とMarksを同じ layout から作る。
  const updateMenu = (out) => {
    if (!out || out.w < 200 || out.h < 200) return;
    const { time, date } = nowParts();
    const cpu = sys.cpu && Number.isFinite(sys.cpu.usage)
      ? `${Math.round(sys.cpu.usage)}%`
      : "—";
    const memUsed =
      sys.mem && sys.mem.totalKb > 0
        ? Math.round(((sys.mem.totalKb - sys.mem.availKb) / sys.mem.totalKb) * 100)
        : null;
    const mem = memUsed == null ? "—" : `${memUsed}%`;
    const battery = (() => {
      const b = sys.battery;
      if (!b) return "—";
      if (!b.present) return b.ac ? "AC" : "—";
      const cap = b.capacity == null ? "—" : `${b.capacity}%`;
      return b.status === "Charging" ? `${cap}+` : cap;
    })();
    const network = (() => {
      const n = sys.network;
      if (!n) return "—";
      if (n.wifi && n.connected) return n.signal == null ? "ON" : `${Math.round(n.signal)}%`;
      if (n.wired) return "LAN";
      if (n.wifi) return "OFF";
      return "—";
    })();

    const layout = menuLayout(out, workspaces.length + 1);
    const rows = workspaces
      .map((w, i) => menuRow(i, w.name, i === menuSel, layout, false))
      .join("");
    const newRow = menuRow(
      workspaces.length,
      "NEW WORKSPACE",
      menuSel === workspaces.length,
      layout,
      true,
    );
    const html =
      `<style>html,body{margin:0;padding:0;width:100%;height:100%;}</style>` +
      `<div style="width:100%;height:100%;padding:${MENU.padY}px ${MENU.padX}px;box-sizing:border-box;display:flex;flex-direction:column;background:#050505;font-family:sans-serif;">` +
      `<div style="display:flex;flex-direction:column;height:${MENU.headerH}px;justify-content:space-between;">` +
      `<div style="display:flex;flex-direction:row;align-items:center;justify-content:space-between;gap:16px;">` +
      `<div style="display:flex;flex-direction:row;align-items:baseline;gap:12px;">` +
      `<span style="font-size:12px;letter-spacing:4px;color:#f2f2f2;">ATLAS</span>` +
      `<span style="font-size:10px;letter-spacing:2px;color:#6f6f6f;">WORKSPACE MENU</span></div>` +
      `<div style="display:flex;flex-direction:row;align-items:center;gap:8px;">` +
      statusPill("BAT", battery) +
      statusPill("CPU", cpu) +
      statusPill("MEM", mem) +
      statusPill("WIFI", network) +
      `</div></div>` +
      `<div style="display:flex;flex-direction:column;gap:4px;">` +
      `<span style="font-size:72px;line-height:1;color:#f5f5f5;letter-spacing:1px;">${time}</span>` +
      `<span style="font-size:13px;letter-spacing:2px;color:#8a8a8a;">${date}</span></div>` +
      `<div style="height:1px;background:#242424;"></div></div>` +
      `<div style="display:flex;flex-direction:column;gap:${layout.gap}px;margin-top:${MENU.listGap}px;">` +
      rows +
      newRow +
      `</div>` +
      `<div style="flex-grow:1;"></div>` +
      `<div style="height:${MENU.footerH}px;display:flex;flex-direction:row;align-items:center;justify-content:space-between;gap:16px;color:#5f5f5f;font-size:10px;letter-spacing:1px;">` +
      `<span>↑↓ SELECT · ENTER OPEN · 1-4 OPEN · N NEW · D DELETE</span>` +
      `<span>CLICK TO OPEN</span></div></div>`;
    if (html !== lastMenuHtml) {
      lastMenuHtml = html;
      Nexus.setOverlay(html);
    }

    // Marks: 行と1対1。高さ・位置は menuLayout と一致させる。
    const marks = workspaces.map((_, i) => ({
      x: layout.x,
      y: layout.top + i * (layout.rowH + layout.gap),
      w: layout.w,
      h: layout.rowH,
      name: `menu:ws:${i}`,
    }));
    marks.push({
      x: layout.x,
      y: layout.top + workspaces.length * (layout.rowH + layout.gap),
      w: layout.w,
      h: layout.rowH,
      name: "menu:new",
    });
    Nexus.setMarks(marks);
    marksCam = null;
  };

  // 作業空間ではバー非表示。タイル基盤を描く。
  // - タイルが無ければ何も出さない (WSを開いた直後はタイル非表示)
  // - 空きタイルのみ暗いグレーで塗る (窓が重なるタイルは塗らない)
  // - フォーカス中タイルは白枠で示す
  const updateBar = (out) => {
    // オーバーレイのON/OFFは updateOverlay が一元管理する (ヒント表示のため)。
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
      // 標準モードではタイル=端末。空きタイルの基盤は描かない。
      if (!TILE_ONLY && t.win == null) return;
      // 可視域でクリップせずタイル全体の画面矩形を出す。画面外へ出るタイルもMarksに
      // 残すことで、カメラ移動のアフィン補間が画面外へ/から滑らかにスライドさせる
      // (部分的に切れるタイルも含めて即時クリップしない)。
      const x = Math.round((t.col - cam.cx) * cw) + WIN_MARGIN;
      const y = Math.round((t.row - cam.cy) * ch) + WIN_MARGIN;
      const w = Math.round(t.cs * cw) - WIN_MARGIN * 2;
      const h = Math.round(t.rs * ch) - WIN_MARGIN * 2;
      // 1画面ぶん以上離れたタイルは描かない (アニメで出入りする分だけ残す)。
      if (
        w < 10 ||
        h < 10 ||
        x + w < -out.w ||
        x > out.w * 2 ||
        y + h < -out.h ||
        y > out.h * 2
      ) {
        return;
      }
      const m = { x, y, w, h, radius: WIN_RADIUS, name: "tile:" + ti };
      // 窓を載せたタイルはクリックをアプリへ通す (枠の描画のみ。選択/フォーカスは
      // クリック時の click-to-focus と window-focused イベントで同期される)。
      if (t.win != null) m.passthrough = true;
      if (TILE_ONLY) {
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
          m.fill = "#161616";
          m.fill_alpha = 1.0;
        }
      }
      if (ti === sel) {
        // フロート/全画面/最大化の窓には枠を出さない (実体とズレるため)。
        const sw = t.win != null ? wins.find((x) => x.id === t.win) : null;
        const skip = sw && (sw.floating || sw.fullscreen || sw.maximized);
        if (!skip) {
          // 標準では窓の外側に見えるよう枠を少し外へ広げる (窓が上に乗るため)。
          if (!TILE_ONLY) {
            m.x -= 3;
            m.y -= 3;
            m.w += 6;
            m.h += 6;
          }
          m.border = "#ffffff";
          m.border_width = 3;
        }
      }
      marks.push(m);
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
    // 分割で追加中の端末はフォーカス/カメラを動かさない。
    if (pendingFill) return;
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

  // 時計・システム状態の更新 (5秒毎)。内容不変時は再描画をスキップする。
  // setInterval はリロード時に自動停止される (旧設定のループ蓄積を防ぐ)。
  refreshSystem();
  Nexus.setInterval(refreshSystem, 5000);

  // ネスト時はCtrl+Alt (実機では ["logo"] 置換でSuper運用)。
  // XKBコード: T=28 Enter=36 Q=24 M=58 N=57 W=25 D=40 O=32 G=42
  // h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35 \=51 R=27
  // 矢印: Left=113 Right=114 Up=111 Down=116
  // (コードが合わない場合はログの hotkey candidate: code=N で実測すること)
  await Nexus.setKeybinds([
    { mods: MOD1, code: 28, action: "spawn:foot", repeat: false },
    // アプリランチャー (外部 wofi drun)。A=38
    { mods: MOD1, code: 38, action: "spawn:wofi --show drun", repeat: false },
    // Enter: 端末タイルを1つ追加 (連続実行しない)。Shift併用で空タイル。
    { mods: MOD1, code: 36, action: "emit:tile-add", repeat: false },
    { mods: MOD2, code: 36, action: "emit:tile-add-empty", repeat: false },
    // Q: フォーカス中タイルを削除 (タイルが無ければ窓を閉じる)
    { mods: MOD1, code: 24, action: "emit:tile-del", repeat: false },
    { mods: MOD1, code: 58, action: "emit:menu", repeat: false },
    { mods: MOD1, code: 20, action: "emit:zoom-out" },
    { mods: MOD1, code: 21, action: "emit:zoom-in" },
    { mods: MOD1, code: 32, action: "emit:overview", repeat: false },
    { mods: MOD1, code: 42, action: "emit:overview", repeat: false },
    // I: 開発用インスペクタHUD (窓/marks/エラー) の切替
    { mods: MOD1, code: 31, action: "inspect", repeat: false },
    { mods: MOD2, code: 46, action: "emit:grow-w" },
    { mods: MOD2, code: 43, action: "emit:shrink-w" },
    { mods: MOD2, code: 44, action: "emit:grow-h" },
    { mods: MOD2, code: 45, action: "emit:shrink-h" },
    // タイルのフォーカス移動 (長押しで連続)
    { mods: MOD1, code: 113, action: "emit:tile-left" },
    { mods: MOD1, code: 114, action: "emit:tile-right" },
    { mods: MOD1, code: 111, action: "emit:tile-up" },
    { mods: MOD1, code: 116, action: "emit:tile-down" },
    // 分割(\\)と合成([=縦 ]=横)
    { mods: MOD1, code: 51, action: "emit:tile-split", repeat: false },
    { mods: MOD1, code: 34, action: "emit:tile-merge-v", repeat: false },
    { mods: MOD1, code: 35, action: "emit:tile-merge-h", repeat: false },
    { mods: MOD1, code: 10, action: "emit:ws-1", repeat: false },
    { mods: MOD1, code: 11, action: "emit:ws-2", repeat: false },
    { mods: MOD1, code: 12, action: "emit:ws-3", repeat: false },
    { mods: MOD1, code: 13, action: "emit:ws-4", repeat: false },
    { mods: MOD1, code: 57, action: "emit:ws-new", repeat: false },
    { mods: MOD1, code: 25, action: "emit:ws-del", repeat: false },
    { mods: MOD1, code: 40, action: "emit:menu-del", repeat: false },
  ]);

  // 移動・ズームはタイル同様にアニメーションさせる (出現は即時=タイルと同じ)。
  await Nexus.configure({
    animations: {
      enabled: !REDUCE,
      duration: 220, easing: "cubic-out", fade: true, slide: true,
      // 拡大縮小は端末の文字が伸びるため標準モードでは即時 (reflow)。
      // タイリング確認モードでは従来のズーム演出を維持する。
      zoom: { enabled: TILE_ONLY, duration: 260, easing: "cubic-out" },
      // カメラ移動時のタイル基盤アニメ品質 (タイリング確認モードで使用)
      marks: "high",
    },
    // 端末に窓余白を付ける (タイルに相当)。名前欄は出さない
    window: { margin: WIN_MARGIN, titlebar: false },
    // フォーカス枠はMarksで1つだけ描くため、Rust内蔵のアクティブ枠は切る。
    effects: { radius: WIN_RADIUS, borderWidth: 0 },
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
        // Enter (または行クリック) で選択中の行を開く。
        case "menu":
        case "tile-add":
          if (menuSel >= workspaces.length) createWs();
          else enterWs(menuSel);
          break;
        // 矢印/左右上下で行を選択する。
        case "tile-up":
        case "tile-left":
          menuSel = (menuSel + workspaces.length) % (workspaces.length + 1);
          break;
        case "tile-down":
        case "tile-right":
          menuSel = (menuSel + 1) % (workspaces.length + 1);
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
      // カメラ移動 (e2e・デバッグ用の内部emit。キーには割り当てない)
      case "pan-left": overviewSaved = null; reflow = false; cam.cx--; break;
      case "pan-right": overviewSaved = null; reflow = false; cam.cx++; break;
      case "pan-up": overviewSaved = null; reflow = false; cam.cy--; break;
      case "pan-down": overviewSaved = null; reflow = false; cam.cy++; break;
      // ---- タイル編集 ----
      case "tile-add":
        // 標準は端末タイル。NEXUS_TILES_ONLY=1 なら空タイル。
        addTileWithTerm();
        break;
      case "tile-add-empty":
        // タイリング確認用: 空タイルだけを追加する (TILE_ONLY時のみ有効)。
        if (TILE_ONLY) {
          addTile();
          clampSel();
        }
        break;
      case "tile-del":
        delTile();
        break;
      case "tile-left": moveSel(-1, 0); break;
      case "tile-right": moveSel(1, 0); break;
      case "tile-up": moveSel(0, -1); break;
      case "tile-down": moveSel(0, 1); break;
      case "tile-split": {
        // 標準は分割でできた新しい区画にも端末を載せる (タイル=端末)。
        // フォーカス/カメラは元の端末に留める (片方が見えなくなるのを防ぐ)。
        const before = tiles.length;
        const orig = selTile();
        const origWin = orig ? orig.win : null;
        splitTile();
        clampSel();
        if (!TILE_ONLY && tiles.length > before) {
          pendingFill = { tile: tiles[tiles.length - 1], focusWin: origWin };
          Nexus.spawn(TILE_TERM);
        }
        break;
      }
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
    closing.delete(e.id);
    const loc = locateWin(e.id);
    detachWin(e.id);
    // 標準モードはタイル=端末。端末が閉じたらタイルも消す (空タイルを残さない)。
    if (!TILE_ONLY && loc) {
      const arr = workspaces[loc.ws].tiles;
      if (arr[loc.idx] && arr[loc.idx].win == null) arr.splice(loc.idx, 1);
      if (loc.ws === curWs) {
        clampSel();
        syncSpots();
      }
    }
    updateOverlay();
    Nexus.relayout();
  });

  // title/appId確定時: タイル所属は変えない (配置はタイルが決める)。
  Nexus.on("window-updated", () => {
    updateOverlay();
  });

  // Ctrl+Alt+左ドラッグの終了: 離した位置のタイルへ窓を移す (占有なら交換)。
  Nexus.on("window-drag-drop", (e) => {
    const out = Nexus.output();
    if (!out || out.w < 100 || out.h < 100) return;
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
      // 閉じている途中の窓は再割当せず隠す (タイル削除時のチラつき防止)。
      if (closing.has(w.id)) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      // フロート窓 (ダイアログ等) はタイルに載せない (Rustがfloat矩形で配置)。
      if (w.floating) {
        clearWinTiles(w.id);
        return {
          id: w.id,
          x: w.floating.x,
          y: w.floating.y,
          w: w.floating.w,
          h: w.floating.h,
          z: 3,
        };
      }
      // 全画面/最大化は出力全体を専有する (タイル配置より優先)。
      if (w.fullscreen || w.maximized) {
        return { id: w.id, x: 0, y: 0, w: output.w, h: output.h, z: w.fullscreen ? 2 : 1 };
      }
      let sp = spots[w.id];
      // 未所属の新しい窓はこのWSのタイルへ割り当てる。
      if (!sp && wsOfWin(w.id) < 0) {
        assignTile(w.id);
        sp = spots[w.id];
      }
      // 他ワークスペース所有の窓は、このWSでは表示しない (別WSへ戻らない)。
      if (wsOfWin(w.id) !== curWs) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      if (!sp) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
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
      // 全体表示 (cam.z=0) は端末を縮小表示 (文字ごとミニチュア)。
      // 標準モードの中間ズームは reflow (全文読める)、タイリング確認は非フォーカスを光学。
      const useBuf = zoomed && !reflow && (cam.z === 0 || (TILE_ONLY && !w.active));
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
    // 出現はタイルと同じく即時。移動/ズームはタイルと同じアニメーション。
    if (kind === "open") return { duration: 0, fade: false, slide: false };
    // 拡大縮小は animations.zoom、移動は全体設定に任せる (上書きしない)。
    return {};
  };

  updateOverlay();
  // 出力サイズが確定する前に updateOverlay すると menu はレイアウトできない
  // (out.w < 200 で return)。確定した最初のフレームで一度だけ描き直す。
  // (window-opened等のイベントが来るまで menu が空のままになるのを防ぐ)
  const bootOut = Nexus.output();
  if (!bootOut || bootOut.w < 200 || bootOut.h < 200) {
    let bootTries = 0;
    const off = Nexus.onFrame(() => {
      bootTries += 1;
      const out = Nexus.output();
      if ((out && out.w >= 200 && out.h >= 200) || bootTries > 180) {
        off();
        updateOverlay();
      }
    });
  }
  console.log("[atlas] ready (menu + workspaces)");
})();
