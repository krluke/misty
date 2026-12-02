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

  // ---- カスタムタイル (E-1c) ----
  //
  // タイル主要内容 (番号バッジ) を **HTML scene** として描画する。
  // タイル scene は「窓より背面」に描画されるため、窓を持たないタイル
  // (NEXUS_TILES_ONLY=1 の空タイル) で見える。クリック/選択は従来どおり
  // Marks (`tile:<i>`) が担うので、tile scene は input をopseしない。
  //
  // state:
  // - tileSceneOut: 最後にタイル scene を置いた出力名
  // - tileScenes:  id -> 署名 (矩形/選択状態が変わったら再送する)
  let tileSceneOut = "";
  let tileScenes = new Map();

  const activeOutputName = () => {
    const list = Nexus.outputs() || [];
    const active = list.find((o) => o && o.active) || list[0];
    return active && active.name ? String(active.name) : "";
  };

  // タイル主要内容 (番号バッジ)。タイル矩形 == viewport なので %/px で配置する。
  const tileBadgeHtml = (index, selected) => {
    const fg = selected ? "#f2f2f2" : "#8d8d8d";
    const dot = selected ? "#f2f2f2" : "#565656";
    const ring = selected ? "rgba(242,242,242,.55)" : "rgba(255,255,255,.14)";
    return (
      `<style>html,body{margin:0;padding:0;width:100%;height:100%;background:transparent;}` +
      `.badge{position:absolute;left:10px;top:8px;display:flex;flex-direction:row;align-items:center;gap:5px;` +
      `padding:3px 8px;border-radius:999px;background:rgba(6,6,6,.78);border:1px solid ${ring};` +
      `color:${fg};font:10px sans-serif;letter-spacing:.5px;line-height:12px;}` +
      `.dot{width:5px;height:5px;border-radius:50%;background:${dot};}</style>` +
      `<div class="badge"><span class="dot"></span><span>${index + 1}</span></div>`
    );
  };

  // タイル scene の削除 (出力別定義を消して global へ戻す)。
  const dropTileScene = (outName, id) => {
    if (outName) Nexus.setTileFor(outName, id, null);
    else Nexus.setTile(id, null);
  };

  // 出力からタイル scene を全消去する (メニューへ戻る / タイル削除時)。
  const clearTileScenes = () => {
    for (const id of tileScenes.keys()) dropTileScene(tileSceneOut, id);
    tileScenes.clear();
  };

  // タイル scene を現在のタイル状態へ同期する。
  // `list` は {id, index, selected, rect:{x,y,w,h}} の配列。
  const syncTileScenes = (list) => {
    const outName = activeOutputName();
    if (outName !== tileSceneOut) {
      // 出力が変わったら前出力のタイル scene を消す。
      for (const id of tileScenes.keys()) dropTileScene(tileSceneOut, id);
      tileScenes.clear();
      tileSceneOut = outName;
    }
    const seen = new Set();
    for (const t of list) {
      seen.add(t.id);
      const r = t.rect;
      const sig = `${r.x},${r.y},${r.w},${r.h},${t.selected ? 1 : 0},${t.index}`;
      if (tileScenes.get(t.id) === sig) continue;
      tileScenes.set(t.id, sig);
      const spec = {
        html: tileBadgeHtml(t.index, t.selected),
        rect: { x: r.x, y: r.y, w: r.w, h: r.h },
        input: false,
        z: 0,
      };
      if (outName) Nexus.setTileFor(outName, t.id, spec);
      else Nexus.setTile(t.id, spec);
    }
    for (const id of Array.from(tileScenes.keys())) {
      if (seen.has(id)) continue;
      tileScenes.delete(id);
      dropTileScene(outName, id);
    }
  };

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
    `${MODLABEL}+M/\` メニュー  ·  ${MODLABEL}+1-9 WS  ·  ${MODLABEL}+←↑↓→ 移動  ·  ${MODLABEL}+Enter 追加  ·  ${MODLABEL}+I 検査` +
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
    // メニュー画面ではタイル scene を消す (WS 入場時に作り直す)。
    clearTileScenes();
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
      clearTileScenes();
      return;
    }
    const wins = Nexus.windows();
    const cw = out.w / vw();
    const ch = out.h / vh();
    const marks = [];
    // カスタムタイル (E-1c) の scene 一覧。矩形は Marks と同じ (出力local logical px)。
    const tileSceneList = [];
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
      let selected = false;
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
          selected = true;
        }
      }
      marks.push(m);
      // タイル scene (E-1c) は **Marks の矩形そのまま** を使う (窓より背面)。
      tileSceneList.push({
        id: "tile:" + ti,
        index: ti,
        selected,
        rect: { x, y, w, h },
      });
    });
    syncTileScenes(tileSceneList);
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

