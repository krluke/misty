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
//
// XKBコード (evdev+8)。T=28 Enter=36 Q=24 M=58 N=57 W=25
// h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35
(async () => {
  const COLS = 8;
  const SPANS = [1, 2, 4];

  // 出力アスペクトからグリッド行数を決める (セル正方形目安)
  const gridRows = () => {
    const out = Nexus.output();
    if (!out.w || !out.h) return 4;
    return Math.max(2, Math.round((COLS * out.h) / out.w));
  };

  const cam = { cx: 0, cy: 0, si: 1 };
  const spots = {}; // id -> {col,row,cs,rs,auto?}
  const workspaces = [{ name: "home", cx: 0, cy: 0, si: 1 }];
  let curWs = 0;
  // mode: "menu" (センタータイル) | "ws" (作業空間)
  let mode = "menu";
  let menuSel = 0;
  const focusTile = { col: 0, row: 0 };

  const S = () => SPANS[cam.si];
  const clampCam = () => {
    const s = S();
    const rows = gridRows();
    cam.cx = Math.max(0, Math.min(COLS - s, cam.cx));
    cam.cy = Math.max(0, Math.min(rows - s, cam.cy));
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

  const applyWs = (i) => {
    curWs = (i + workspaces.length) % workspaces.length;
    const w = workspaces[curWs];
    cam.cx = w.cx;
    cam.cy = w.cy;
    cam.si = Math.min(w.si, SPANS.length - 1);
    clampCam();
  };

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
  const ROW_H = 64;
  const HEADER_H = 150;
  let lastGrid = "";

  const updateOverlay = () => {
    const out = Nexus.output();
    if (mode === "menu") {
      updateMenu(out);
    } else {
      updateBar(out);
    }
    // 方眼: 作業空間のみ (タイル割を薄表示)。メニューでは消す
    const gridKey = `${mode}:${out.w}x${out.h}:${S()}`;
    if (gridKey !== lastGrid) {
      lastGrid = gridKey;
      if (mode === "ws" && out.w > 100) {
        Nexus.configure({
          grid: { show: true, step: Math.max(20, Math.round(out.w / S())), color: "#ffffff", alpha: 0.08 },
        });
      } else {
        Nexus.configure({ grid: { show: false, step: 0 } });
      }
    }
  };

  // センタータイル: 行確定レイアウト (header + N行 + 新規行)。座標計算と一致させる
  const updateMenu = (out) => {
    const rows = workspaces
      .map((w, i) => {
        const sel = i === menuSel;
        const bg = sel ? "#2a3358" : "#0d1122aa";
        return `<div style="display:flex;flex-direction:row;align-items:center;gap:12px;margin:0 120px;padding:0 18px;height:${ROW_H}px;background:${bg};border-radius:12px;color:#e8ecf8;font-size:20px">` +
          `<span>${sel ? "▶" : " "} [${i + 1}] ${w.name}</span><span>cam(${w.cx},${w.cy})x${SPANS[Math.min(w.si, SPANS.length - 1)]}</span></div>`;
      })
      .join("");
    const ni = workspaces.length;
    const selNew = menuSel === ni;
    const newRow =
      `<div style="display:flex;flex-direction:row;align-items:center;gap:12px;margin:0 120px;padding:0 18px;height:${ROW_H}px;background:${selNew ? "#2a3358" : "#0d1122aa"};border-radius:12px;color:#9fe6a0;font-size:20px">` +
      `<span>${selNew ? "▶" : " "} + New Workspace</span></div>`;
    const html =
      `<div style="display:flex;flex-direction:column;width:100%;height:100%">` +
      `<div style="display:flex;flex-direction:column;align-items:center;justify-content:center;height:${HEADER_H}px">` +
      `<span style="color:#e8ecf8;font-size:44px">⬢ Nexus</span>` +
      `<span style="color:#9aa3c0;font-size:24px">${nowHHMM()} — choose a workspace</span></div>` +
      rows + newRow +
      `<div style="display:flex;flex-direction:row;align-items:center;justify-content:center;gap:10px;margin:12px;color:#9aa3c0;font-size:14px">` +
      `<span>[/]/1..4 select · M open · N new · D delete</span></div>` +
      `</div>`;
    Nexus.setOverlay(html);

    // Marks: 行と1対1 (header分オフセット)。クリックで入室・作成
    const marks = [];
    workspaces.forEach((w, i) => {
      marks.push({
        x: 120, y: HEADER_H + i * ROW_H, w: Math.max(10, out.w - 240), h: ROW_H,
        name: `menu:ws:${i}`,
      });
    });
    marks.push({
      x: 120, y: HEADER_H + ni * ROW_H, w: Math.max(10, out.w - 240), h: ROW_H,
      border: "#9fe6a0", border_width: 2, name: "menu:new",
    });
    Nexus.setMarks(marks);
  };

  const updateBar = (out) => {
    const w = workspaces[curWs];
    const names = workspaces
      .map((x, i) => (i === curWs ? `[${i + 1}:${x.name}]` : `${i + 1}:${x.name}`))
      .join(" ");
    const html =
      `<div style="display:flex;flex-direction:column;justify-content:flex-end;width:100%;height:100%">` +
      `<div style="display:flex;flex-direction:row;align-items:center;gap:10px;margin:12px;padding:8px 14px;background:#0d1122dd;border-radius:14px;color:#e8ecf8;font-size:14px">` +
      `<span>⬢ ${w.name}</span><span>${nowHHMM()}</span><span>${names}</span><span>cam(${cam.cx},${cam.cy})x${S()}</span><span>M: menu</span>` +
      `</div></div>`;
    Nexus.setOverlay(html);
    Nexus.setMarks([]);
  };

  // Marksクリック: メニュー行→入室・作成
  Nexus.on("mark", (e) => {
    const m = /^menu:ws:(\d+)$/.exec(e.name || "");
    if (m) {
      const i = Number(m[1]);
      if (i >= 0 && i < workspaces.length) {
        enterWs(i);
        updateOverlay();
        Nexus.relayout();
      }
      return;
    }
    if (e.name === "menu:new" && mode === "menu") {
      createWs();
      updateOverlay();
      Nexus.relayout();
    }
  });

  const createWs = () => {
    const n = workspaces.length + 1;
    workspaces.push({ name: `ws${n}`, cx: 0, cy: 0, si: 1 });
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
  // XKBコード: T=28 Enter=36 Q=24 M=58 N=57 W=25 D=40
  // h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35
  await Nexus.setKeybinds([
    { mods: ["ctrl", "alt"], code: 28, action: "spawn:foot" },
    { mods: ["ctrl", "alt"], code: 36, action: "spawn:alacritty" },
    { mods: ["ctrl", "alt"], code: 24, action: "close" },
    { mods: ["ctrl", "alt"], code: 58, action: "emit:menu" },
    { mods: ["ctrl", "alt"], code: 20, action: "emit:zoom-out" },
    { mods: ["ctrl", "alt"], code: 21, action: "emit:zoom-in" },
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
    { mods: ["ctrl", "alt"], code: 40, action: "emit:menu-del" },
  ]);

  await Nexus.configure({
    animations: { duration: 220, easing: "cubic-out", fade: true, slide: true },
  });

  const activeSpot = () => {
    const wins = Nexus.windows();
    const a = wins.find((w) => w.active);
    return a ? { id: a.id, sp: spots[a.id] } : null;
  };

  // メニューでは起動・配置操作を受け付けない (作業空間の作成・選択のみ)
  Nexus.on("key", (e) => {
    console.log(`[atlas] key=${e.name} mode=${mode} cam=(${cam.cx},${cam.cy})x${S()}`);
    if (mode === "menu") {
      switch (e.name) {
        case "menu":
          if (menuSel >= workspaces.length) createWs();
          else enterWs(menuSel);
          break;
        case "ws-next": menuSel = (menuSel + 1) % (workspaces.length + 1); break;
        case "ws-prev": menuSel = (menuSel + workspaces.length) % (workspaces.length + 1); break;
        case "ws-1": case "ws-2": case "ws-3": case "ws-4": {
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
        workspaces[curWs] = { name: workspaces[curWs].name, cx: cam.cx, cy: cam.cy, si: cam.si };
        mode = "menu";
        menuSel = curWs;
        break;
      }
      case "zoom-out":
        if (cam.si < SPANS.length - 1) cam.si++;
        break;
      case "zoom-in":
        if (cam.si > 0) cam.si--;
        break;
      case "pan-left": cam.cx--; break;
      case "pan-right": cam.cx++; break;
      case "pan-up": cam.cy--; break;
      case "pan-down": cam.cy++; break;
      case "ws-next": applyWs(curWs + 1); break;
      case "ws-prev": applyWs(curWs - 1); break;
      case "ws-new": createWs(); break;
      case "ws-del": {
        if (workspaces.length > 1) {
          workspaces.splice(curWs, 1);
          applyWs(Math.min(curWs, workspaces.length - 1));
        }
        break;
      }
      case "ws-1": case "ws-2": case "ws-3": case "ws-4": {
        const i = Number(e.name.slice(3)) - 1;
        if (i < workspaces.length) applyWs(i);
        break;
      }
      case "grow-w": case "shrink-w": case "grow-h": case "shrink-h": {
        const t = activeSpot();
        if (t && t.sp) {
          const rows = gridRows();
          if (e.name === "grow-w") t.sp.cs = Math.min(COLS - t.sp.col, t.sp.cs + 1);
          if (e.name === "shrink-w") t.sp.cs = Math.max(1, t.sp.cs - 1);
          if (e.name === "grow-h") t.sp.rs = Math.min(rows - t.sp.row, t.sp.rs + 1);
          if (e.name === "shrink-h") t.sp.rs = Math.max(1, t.sp.rs - 1);
        }
        break;
      }
      default:
        return;
    }
    clampCam();
    // 作業空間のカメラを保存する
    workspaces[curWs] = { name: workspaces[curWs].name, cx: cam.cx, cy: cam.cy, si: cam.si };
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
    if (zone === "unknown") return;
    const [ac, ar] = ZONE_ANCHOR[zone];
    const next = nearestFree(ac, Math.min(ar, gridRows() - 1));
    next.auto = false;
    spots[e.id] = next;
    updateOverlay();
    Nexus.relayout();
  });

  globalThis.__nexus_on_layout = (windows, output) => {
    // メニュー中は全窓を除外する (アプリ操作不可)
    if (mode === "menu") {
      return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true }));
    }
    const rows = gridRows();
    const s = S();
    const cw = output.w / s;
    const ch = output.h / s;
    return windows.map((w) => {
      let sp = spots[w.id];
      if (!sp) {
        sp = placeFor(w.appId, w.title);
        spots[w.id] = sp;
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
  console.log("[atlas] ready (menu + workspaces)");
})();
