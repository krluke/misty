// Atlas試作 Step2: タイル・グリッド + カメラ・ワークスペース。
// NEXUS_CONFIG=samples/configs/atlas.js cargo run
//
// - 8x8グリッド、窓はセル矩形 {col,row,cs,rs} に所属
// - カメラ {cx,cy,S} (S=可視スパン)。範囲外は hidden
// - ワークスペースは名前付きカメラ。キー・Marksクリックで切替
// - 意味分区: appId/titleで役割ゾーンへ自動吸着、未知は螺旋配置
// - Super+R で再読み込み (状態はリセットされる点に注意)

// XKBコード (evdev+8)。h/j/k/l=43/44/45/46、minus=20、equal=21、1-4=10-13
(async () => {
  const COLS = 8;
  const ROWS = 8;
  const SPANS = [1, 2, 4, 8];

  const cam = { cx: 0, cy: 0, si: 1 };
  const spots = {}; // id -> {col,row,cs,rs}
  const workspaces = [
    { name: "home", cx: 0, cy: 0, si: 1 },
    { name: "wall", cx: 4, cy: 0, si: 2 },
  ];
  let curWs = 0;
  const focusTile = { col: 0, row: 0 };
  // Overview (NiriのSuper+O相当): 全体表示と元のカメラをトグルする
  let overviewSaved = null;

  const S = () => SPANS[cam.si];
  const clampCam = () => {
    const s = S();
    cam.cx = Math.max(0, Math.min(COLS - s, cam.cx));
    cam.cy = Math.max(0, Math.min(ROWS - s, cam.cy));
  };

  const occupied = (col, row, exceptId) => {
    return Object.entries(spots).some(([id, sp]) => {
      if (Number(id) === exceptId) return false;
      return col >= sp.col && col < sp.col + sp.cs && row >= sp.row && row < sp.row + sp.rs;
    });
  };

  // 意味分区: appId/titleで役割ゾーンを決める。未知は螺旋 (生成配置)。
  const zoneOf = (appId, title) => {
    const s = `${appId || ""} ${title || ""}`;
    if (/foot|alacritty|kitty|terminal|wezterm|console/i.test(s)) return "term";
    if (/firefox|chrom|browser|safari/i.test(s)) return "browser";
    if (/chat|discord|slack|telegram|mail|thunderbird/i.test(s)) return "dock";
    if (/mpv|vlc|video|music|spotify|player/i.test(s)) return "stage";
    return "spiral";
  };
  // ゾーンの起点セル (term=左上、browser=右上、dock=右端、stage=中央)
  const ZONE_ANCHOR = { term: [0, 0], browser: [4, 0], dock: [7, 0], stage: [3, 3] };
  let spiralN = 0;

  const nearestFree = (ac, ar) => {
    let best = null;
    let bestD = 1e9;
    for (let r = 0; r < ROWS; r++) {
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

  // Vogel螺旋で未知アプリを分散配置する。カメラ内可視セルを優先し、
  // 画面外に飛ばさない (open時はtitle/appIdが空の場合があるため)。
  const spiralSpot = () => {
    const s = S();
    const ccx = cam.cx + s / 2 - 0.5;
    const ccy = cam.cy + s / 2 - 0.5;
    for (let k = 0; k < 64; k++) {
      const n = spiralN++;
      const r = 0.9 * Math.sqrt(n);
      const t = n * 2.399963;
      const c = Math.round(ccx + r * Math.cos(t));
      const rr = Math.round(ccy + r * Math.sin(t));
      if (c < 0 || rr < 0 || c >= COLS || rr >= ROWS) continue;
      if (!occupied(c, rr, -1)) {
        const inView = c >= cam.cx && c < cam.cx + s && rr >= cam.cy && rr < cam.cy + s;
        if (inView) return { col: c, row: rr, cs: 1, rs: 1 };
      }
    }
    return nearestFree(focusTile.col, focusTile.row);
  };

  // auto=true: メタデータ確定時 (window-updated) に配置し直す対象
  const placeFor = (appId, title) => {
    const zone = zoneOf(appId, title);
    if (zone === "spiral") {
      // open時はtitle/appIdが空の場合あり。可視優先で仮置きし後で zoned する
      const sp = spiralSpot();
      sp.auto = true;
      return sp;
    }
    const [ac, ar] = ZONE_ANCHOR[zone];
    // フォーカスタイルが空いていれば最優先 (連続作業の近接性)
    if (!occupied(focusTile.col, focusTile.row, -1)) {
      return { col: focusTile.col, row: focusTile.row, cs: 1, rs: 1, auto: false };
    }
    const sp = nearestFree(ac, ar);
    sp.auto = false;
    return sp;
  };

  const freeSpot = () => nearestFree(focusTile.col, focusTile.row);

  const applyWs = (i) => {
    curWs = (i + workspaces.length) % workspaces.length;
    const w = workspaces[curWs];
    cam.cx = w.cx;
    cam.cy = w.cy;
    cam.si = w.si;
    clampCam();
  };

  const nowHHMM = () => {
    const d = new Date(Date.now() + 9 * 3600 * 1000);
    const p = (n) => String(n).padStart(2, "0");
    return `${p(d.getUTCHours())}:${p(d.getUTCMinutes())}`;
  };

  // センタータイル相当: 中央の大文字 (現WS名。クリックでWorkspace 1へ) +
  // 下部情報バー (時刻・WS一覧・カメラ)。WS領域は緑縁Marksで表示する。
  let lastGrid = "";
  const updateOverlay = () => {
    const out = Nexus.output();
    const names = workspaces
      .map((w, i) => (i === curWs ? `[${i + 1}:${w.name}]` : `${i + 1}:${w.name}`))
      .join(" ");
    const big = `Workspace ${curWs + 1}: ${workspaces[curWs].name}`;
    const html =
      `<div style="display:flex;flex-direction:column;width:100%;height:100%">` +
      `<div style="display:flex;flex-direction:row;align-items:center;justify-content:center;flex-grow:1">` +
      `<span style="color:#e8ecf8;font-size:56px">${big}</span></div>` +
      `<div style="display:flex;flex-direction:row;align-items:center;gap:10px;margin:12px;padding:8px 14px;background:#0d1122dd;border-radius:14px;color:#e8ecf8;font-size:14px">` +
      `<span>⬢ Atlas${overviewSaved ? " OVERVIEW" : ""}</span><span>${nowHHMM()}</span><span>${names}</span><span>cam(${cam.cx},${cam.cy})x${S()}</span>` +
      `</div></div>`;
    Nexus.setOverlay(html);

    // 方眼グリッド: 全体表示・ズームアウト時のみ薄く表示
    const s = S();
    const gridKey = `${s}:${out.w}x${out.h}`;
    if (gridKey !== lastGrid) {
      lastGrid = gridKey;
      Nexus.configure({
        grid: s > 1
          ? { show: true, step: Math.max(20, Math.round(out.w / s)), color: "#ffffff", alpha: 0.08 }
          : { show: false, step: 0 },
      });
    }

    // Marks: 中央大文字ホットスポット (→Workspace 1) + WS緑縁
    const marks = [];
    const bw = 520;
    const bh = 100;
    marks.push({
      x: Math.max(0, Math.round((out.w - bw) / 2)),
      y: Math.max(0, Math.round((out.h - bh) / 2) - 40),
      w: Math.min(bw, out.w),
      h: bh,
      name: "ws:0",
    });
    const cw = out.w / s;
    const ch = out.h / s;
    workspaces.forEach((w, i) => {
      const ws = SPANS[w.si];
      const x = Math.round((w.cx - cam.cx) * cw);
      const y = Math.round((w.cy - cam.cy) * ch);
      const ww = Math.round(ws * cw);
      const hh = Math.round(ws * ch);
      if (x + ww <= 0 || y + hh <= 0 || x >= out.w || y >= out.h) return;
      marks.push({
        x: Math.max(0, x), y: Math.max(0, y),
        w: Math.min(ww, out.w - Math.max(0, x)),
        h: Math.min(hh, out.h - Math.max(0, y)),
        border: "#00cc66", border_width: 3, name: `ws:${i}`,
      });
    });
    Nexus.setMarks(marks);
  };

  // Marksクリック: WS領域・中央大文字からワークスペース移動
  Nexus.on("mark", (e) => {
    const m = /^ws:(\d+)$/.exec(e.name || "");
    if (!m) return;
    const i = Number(m[1]);
    if (i >= 0 && i < workspaces.length) {
      overviewSaved = null;
      applyWs(i);
      updateOverlay();
      Nexus.relayout();
    }
  });

  // 時刻表示の生更新 (20秒毎。内容不変時はcompositor側で再描画スキップ)
  (async () => {
    for (;;) {
      await Nexus.sleep(20000);
      updateOverlay();
    }
  })();

  // ネスト時は親コンポジタ (niri等) がSuper系を横取りするため、すべてCtrl+Alt。
  // 実機直起動では ["logo"] に置換すればSuper運用になる。
  // XKBコード: T=28 Enter=36 Q=24 -/==20/21 h/j/k/l=43/44/45/46 1-4=10-13 [/]=34/35 O=32 N=57 W=25
  await Nexus.setKeybinds([
    { mods: ["ctrl", "alt"], code: 28, action: "spawn:foot" },
    { mods: ["ctrl", "alt"], code: 36, action: "spawn:alacritty" },
    { mods: ["ctrl", "alt"], code: 24, action: "close" },
    { mods: ["ctrl", "alt"], code: 20, action: "emit:zoom-out" },
    { mods: ["ctrl", "alt"], code: 21, action: "emit:zoom-in" },
    { mods: ["ctrl", "alt"], code: 32, action: "emit:overview" },
    { mods: ["ctrl", "alt"], code: 43, action: "emit:pan-left" },
    { mods: ["ctrl", "alt"], code: 44, action: "emit:pan-down" },
    { mods: ["ctrl", "alt"], code: 45, action: "emit:pan-up" },
    { mods: ["ctrl", "alt"], code: 46, action: "emit:pan-right" },
    { mods: ["ctrl", "alt", "shift"], code: 46, action: "emit:grow-w" },
    { mods: ["ctrl", "alt", "shift"], code: 43, action: "emit:shrink-w" },
    { mods: ["ctrl", "alt", "shift"], code: 44, action: "emit:grow-h" },
    { mods: ["ctrl", "alt", "shift"], code: 45, action: "emit:shrink-h" },
    { mods: ["ctrl", "alt"], code: 10, action: "emit:ws-1" },
    { mods: ["ctrl", "alt"], code: 11, action: "emit:ws-2" },
    { mods: ["ctrl", "alt"], code: 12, action: "emit:ws-3" },
    { mods: ["ctrl", "alt"], code: 13, action: "emit:ws-4" },
    { mods: ["ctrl", "alt"], code: 34, action: "emit:ws-prev" },
    { mods: ["ctrl", "alt"], code: 35, action: "emit:ws-next" },
    { mods: ["ctrl", "alt"], code: 57, action: "emit:ws-new" },
    { mods: ["ctrl", "alt"], code: 25, action: "emit:ws-del" },
  ]);

  await Nexus.configure({
    animations: { duration: 220, easing: "cubic-out", fade: true, slide: true },
  });

  const activeSpot = () => {
    const wins = Nexus.windows();
    const a = wins.find((w) => w.active);
    return a ? { id: a.id, sp: spots[a.id] } : null;
  };

  Nexus.on("key", (e) => {
    console.log(`[atlas] key=${e.name} cam=(${cam.cx},${cam.cy})x${S()}`);
    const s = S();
    switch (e.name) {
      case "zoom-out":
        overviewSaved = null;
        if (cam.si < SPANS.length - 1) cam.si++;
        break;
      case "zoom-in":
        overviewSaved = null;
        if (cam.si > 0) cam.si--;
        break;
      case "overview":
        // 全体表示⇔元のカメラをトグル (NiriのSuper+O相当)
        if (overviewSaved) {
          cam.cx = overviewSaved.cx;
          cam.cy = overviewSaved.cy;
          cam.si = overviewSaved.si;
          overviewSaved = null;
        } else {
          overviewSaved = { cx: cam.cx, cy: cam.cy, si: cam.si };
          cam.cx = 0;
          cam.cy = 0;
          cam.si = SPANS.length - 1;
        }
        break;
      case "pan-left": overviewSaved = null; cam.cx--; break;
      case "pan-right": overviewSaved = null; cam.cx++; break;
      case "pan-up": overviewSaved = null; cam.cy--; break;
      case "pan-down": overviewSaved = null; cam.cy++; break;
      case "ws-next": overviewSaved = null; applyWs(curWs + 1); break;
      case "ws-prev": overviewSaved = null; applyWs(curWs - 1); break;
      case "ws-new": {
        overviewSaved = null;
        const n = workspaces.length + 1;
        workspaces.push({ name: `ws${n}`, cx: cam.cx, cy: cam.cy, si: cam.si });
        applyWs(workspaces.length - 1);
        break;
      }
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
        const i = Number(e.name.slice(3)) - 1;
        if (i < workspaces.length) applyWs(i);
        break;
      }
      case "grow-w": case "shrink-w": case "grow-h": case "shrink-h": {
        const t = activeSpot();
        if (t && t.sp) {
          if (e.name === "grow-w") t.sp.cs = Math.min(COLS - t.sp.col, t.sp.cs + 1);
          if (e.name === "shrink-w") t.sp.cs = Math.max(1, t.sp.cs - 1);
          if (e.name === "grow-h") t.sp.rs = Math.min(ROWS - t.sp.row, t.sp.rs + 1);
          if (e.name === "shrink-h") t.sp.rs = Math.max(1, t.sp.rs - 1);
        }
        break;
      }
      default:
        return;
    }
    clampCam();
    updateOverlay();
    Nexus.relayout();
  });

  Nexus.on("window-opened", (e) => {
    spots[e.id] = placeFor(e.appId, e.title);
    updateOverlay();
  });

  Nexus.on("window-closed", (e) => {
    delete spots[e.id];
    updateOverlay();
  });

  // title/appId確定時: 仮置き (auto) の窓を本来のゾーンへ配置し直す
  Nexus.on("window-updated", (e) => {
    const sp = spots[e.id];
    if (!sp || !sp.auto) return;
    const zone = zoneOf(e.appId, e.title);
    if (zone === "spiral") return;
    const [ac, ar] = ZONE_ANCHOR[zone];
    const next = nearestFree(ac, ar);
    next.auto = false;
    spots[e.id] = next;
    updateOverlay();
    Nexus.relayout();
  });

  globalThis.__nexus_on_layout = (windows, output) => {
    const s = S();
    const cw = output.w / s;
    const ch = output.h / s;
    return windows.map((w) => {
      let sp = spots[w.id];
      if (!sp) {
        sp = placeFor(w.appId, w.title);
        spots[w.id] = sp;
      }
      if (w.active) {
        focusTile.col = sp.col;
        focusTile.row = sp.row;
      }
      // カメラ範囲との重なり判定
      const c0 = Math.max(sp.col, cam.cx);
      const c1 = Math.min(sp.col + sp.cs, cam.cx + s);
      const r0 = Math.max(sp.row, cam.cy);
      const r1 = Math.min(sp.row + sp.rs, cam.cy + s);
      if (c0 >= c1 || r0 >= r1) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      return {
        id: w.id,
        x: Math.round((c0 - cam.cx) * cw),
        y: Math.round((r0 - cam.cy) * ch),
        w: Math.max(50, Math.round((c1 - c0) * cw)),
        h: Math.max(50, Math.round((r1 - r0) * ch)),
        z: w.active ? 1 : 0,
      };
    });
  };

  globalThis.__nexus_on_transition = (kind) => {
    if (kind === "open") return { duration: 300, fade: true, slide: true };
    return { duration: 200, fade: false, slide: true };
  };

  updateOverlay();
  console.log("[atlas] ready (8x8 grid, camera+workspaces)");
})();
