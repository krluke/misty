// ブラウザプレビュー用の Nexus API モック。
// compositor内では本物の Nexus が存在するため何もしない。
// 使い方: サンプルHTMLで各 taskbar.js / launcher.js より先に読み込む。
(function () {
  if (typeof globalThis.Nexus !== "undefined") return;

  const handlers = {};
  const windows = [
    { id: 1, x: 8, y: 8, w: 944, h: 600, active: true, title: "foot", appId: "foot", pid: 1001, cmd: "foot" },
    { id: 2, x: 960, y: 8, w: 944, h: 600, active: false, title: "alacritty", appId: "Alacritty", pid: 1002, cmd: "alacritty" },
  ];
  let nextId = 3;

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

  globalThis.Nexus = {
    log(msg) {
      console.log("[nexus]", String(msg));
    },
    spawn(cmd) {
      console.log("[mock-nexus] spawn:", cmd);
      const id = nextId++;
      const base = String(cmd).split("/").pop().split(" ")[0] || cmd;
      windows.push({ id, x: 8, y: 8, w: 600, h: 400, active: false, title: base, appId: base, pid: 2000 + id, cmd: base });
      emit("window-opened", { id, title: base, appId: base, pid: 2000 + id, cmd: base });
      return true;
    },
    windows() {
      return windows.map((w) => ({ ...w }));
    },
    output() {
      return { w: 1920, h: 1080 };
    },
    closeActive() {
      const i = windows.findIndex((w) => w.active);
      if (i >= 0) {
        const [gone] = windows.splice(i, 1);
        if (windows.length > 0) windows[0].active = true;
        emit("window-closed", { id: gone.id });
        return true;
      }
      return false;
    },
    focus(id) {
      const w = windows.find((w) => w.id === Number(id));
      if (!w) return false;
      windows.forEach((v) => (v.active = v === w));
      return true;
    },
    sleep(ms) {
      return new Promise((resolve) => setTimeout(resolve, ms));
    },
    configure(obj) {
      console.log("[mock-nexus] configure:", obj);
      return true;
    },
    on(type, cb) {
      if (typeof cb !== "function") throw new TypeError("callback must be a function");
      (handlers[type] ||= []).push(cb);
    },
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
