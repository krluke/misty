// ブラウザプレビュー用の Nexus API モック。
// compositor内では本物の Nexus が存在するため何もしない。
// 実APIと同じ形状 (非同期はPromise) を保つこと。
// 使い方: サンプルHTMLで各 taskbar.js / launcher.js より先に読み込む。
(function () {
  if (typeof globalThis.Nexus !== "undefined") return;

  const handlers = {};
  const windows = [
    { id: 1, x: 8, y: 8, w: 944, h: 600, active: true, title: "foot", appId: "foot", pid: 1001, cmd: "foot" },
    { id: 2, x: 960, y: 8, w: 944, h: 600, active: false, title: "alacritty", appId: "Alacritty", pid: 1002, cmd: "alacritty" },
  ];
  let nextId = 3;
  const mockApps = [
    { id: "foot", name: "Foot Terminal", exec: "foot", icon: "foot", categories: ["TerminalEmulator"] },
    { id: "alacritty", name: "Alacritty", exec: "alacritty", icon: "Alacritty", categories: ["TerminalEmulator"] },
    { id: "firefox", name: "Firefox", exec: "firefox %u", icon: "firefox", categories: ["Network", "WebBrowser"] },
  ];

  function emit(type, extra) {
    const e = Object.assign({ type }, extra);
    for (const cb of handlers[type] || []) {
      try {
        cb(e);
      } catch (err) {
        console.error("[mock-nexus] handler error:", err);
      }
    }
  }

  function on(type, cb) {
    if (typeof cb !== "function") throw new TypeError("callback must be a function");
    ((handlers[type] ||= []).push(cb));
    return () => {
      const list = handlers[type] || [];
      const i = list.indexOf(cb);
      if (i >= 0) list.splice(i, 1);
    };
  }

  globalThis.Nexus = {
    version: () => Promise.resolve({ api: "1", compositor: "mock" }),
    capabilities: () =>
      Promise.resolve([
        "windows", "spawn", "layout", "overlay", "configure", "keybinds",
        "sleep", "apps", "theme", "notification", "stats", "battery", "network", "bridge", "animations", "effects",
      ]),
    ready: () => Promise.resolve(),
    log(msg) {
      console.log("[nexus]", String(msg));
    },
    windows() {
      return windows.map((w) => ({ ...w }));
    },
    output() {
      return { w: 1920, h: 1080 };
    },
    outputs() {
      return [{ name: "mock-0", x: 0, y: 0, w: 1920, h: 1080 }];
    },
    spawn(cmd) {
      console.log("[mock-nexus] spawn:", cmd);
      const id = nextId++;
      const base = String(cmd).split("/").pop().split(" ")[0] || String(cmd);
      windows.push({
        id, x: 8, y: 8, w: 600, h: 400, active: false,
        title: base, appId: base, pid: 2000 + id, cmd: base,
      });
      emit("window-opened", { id, title: base, appId: base, pid: 2000 + id, cmd: base });
      return Promise.resolve(true);
    },
    closeActive() {
      const i = windows.findIndex((w) => w.active);
      if (i >= 0) {
        const [gone] = windows.splice(i, 1);
        if (windows.length > 0) windows[0].active = true;
        emit("window-closed", { id: gone.id });
        return Promise.resolve(true);
      }
      return Promise.resolve(false);
    },
    focus(id) {
      const w = windows.find((w) => w.id === Number(id));
      if (!w) return Promise.resolve(false);
      windows.forEach((v) => (v.active = v === w));
      return Promise.resolve(true);
    },
    configure(obj) {
      console.log("[mock-nexus] configure:", obj);
      return Promise.resolve(true);
    },
    sleep(ms) {
      return new Promise((resolve) => setTimeout(resolve, ms));
    },
    setKeybinds(table) {
      console.log("[mock-nexus] setKeybinds:", (table || []).length, "entries");
      return Promise.resolve(true);
    },
    setOverlay(html) {
      console.log("[mock-nexus] setOverlay:", String(html ?? "").length, "bytes");
      return Promise.resolve(true);
    },
    setTile(id, spec) {
      console.log("[mock-nexus] setTile:", String(id ?? ""), JSON.stringify(spec ?? null));
      return Promise.resolve(true);
    },
    setTileFor(output, id, spec) {
      console.log(
        "[mock-nexus] setTileFor:",
        String(output ?? ""),
        String(id ?? ""),
        JSON.stringify(spec ?? null),
      );
      return Promise.resolve(true);
    },
    notificationZone() {
      return Promise.resolve({
        outputs: [],
        width: 360,
        height: 64,
        margin: 16,
        hint: true,
      });
    },
    relayout() {
      return Promise.resolve(true);
    },
    setMarks(marks) {
      console.log("[mock-nexus] setMarks:", (marks || []).length, "entries");
      return Promise.resolve(true);
    },
    apps: {
      list: () => Promise.resolve(mockApps.map((a) => ({ ...a, categories: [...a.categories] }))),
      search: async (query) => {
        const q = String(query ?? "").trim().toLowerCase();
        const all = await globalThis.Nexus.apps.list();
        if (!q) return all;
        return all.filter(
          (a) =>
            a.name.toLowerCase().includes(q) ||
            a.id.toLowerCase().includes(q) ||
            (a.exec || "").toLowerCase().includes(q),
        );
      },
      launch: (id) => {
        console.log("[mock-nexus] launch:", id);
        return Promise.resolve(true);
      },
      categories: async () => {
        const all = await globalThis.Nexus.apps.list();
        return [...new Set(all.flatMap((a) => a.categories || []))].sort();
      },
    },
    setTheme(patch) {
      console.log("[mock-nexus] setTheme:", JSON.stringify(patch ?? {}));
      return Promise.resolve(true);
    },
    setThemeFor(output, patch) {
      console.log("[mock-nexus] setThemeFor:", String(output ?? ""), JSON.stringify(patch ?? {}));
      return Promise.resolve(true);
    },
    theme: {
      // 現在のテーマ。`{global:{...}, perOutput:{...}}` の形。
      get: () =>
        Promise.resolve({
          global: {
            dark: true,
            accent: "#5b6cff",
            text: "#eaf2fb",
            muted: "#8fa3b8",
            background: "#0d1117",
            panel: "#16202e",
            panelAlt: "#1d2a3a",
            border: "#2b3a4a",
            radius: "10px",
            font: "sans-serif",
            fonts: {},
            textScale: 1.0,
          },
          perOutput: {},
        }),
      set(patch) {
        console.log("[mock-nexus] theme.set:", JSON.stringify(patch ?? {}));
        return Promise.resolve(true);
      },
      setFor(output, patch) {
        console.log(
          "[mock-nexus] theme.setFor:",
          String(output ?? ""),
          JSON.stringify(patch ?? {}),
        );
        return Promise.resolve(true);
      },
      on,
    },
    // 通知 / OSD (E-5)。
    notify(spec) {
      console.log("[mock-nexus] notify:", JSON.stringify(spec ?? {}));
      return Promise.resolve(true);
    },
    dismissNotification(id) {
      console.log("[mock-nexus] dismissNotification:", String(id ?? ""));
      return Promise.resolve(true);
    },
    notifications() {
      return Promise.resolve({ items: [], count: 0, maxVisiblePerOutput: 3 });
    },
    stats: {
      cpu: () => Promise.resolve({ usage: 12.5, total: 1000, idle: 875 }),
      memory: () => Promise.resolve({ totalKb: 8000000, availKb: 4000000 }),
      battery: () =>
        Promise.resolve({ present: true, capacity: 72, status: "Discharging", ac: false }),
      network: () =>
        Promise.resolve({
          wifi: true,
          connected: true,
          interface: "wlan0",
          signal: 68,
          wired: false,
          online: true,
        }),
    },
    on,
  };

  // compositor側の呼び出しに対する互換スタブ
  globalThis.__nexus_dispatch = (events) => {
    for (const e of events) {
      for (const cb of handlers[e.type] || []) cb(e);
    }
  };
  globalThis.__nexus_request_layout = () => null;

  // devtoolsから触る用
  globalThis.__mockNexus = { windows, emit };

  console.log("[mock-nexus] ready (browser preview mode)");
})();
