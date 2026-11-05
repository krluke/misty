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
