// compositor内ブラウザ用の Nexus 実装 (HTTPブリッジ経由)。
// 同一オリジン (127.0.0.1 のブリッジ配信) で開かれた場合のみ有効化し、
// mock-nexus.js の定義を実データ駆動で上書きする。
// file:// 等では何もせず、mock がそのまま使われる。
// 実APIと同じ形状 (操作系はPromise) を保つこと。
(function () {
  const host = location.hostname;
  const isBridge =
    host === "127.0.0.1" || host === "localhost" || host === "[::1]";
  if (!isBridge) return;

  const BASE = `${location.protocol}//${location.host}`;
  const handlers = {};
  const cache = { windows: [], output: { w: 0, h: 0 }, outputs: [] };

  // 認証トークンはURLフラグメント (#token=...) で渡す。フラグメントは
  // サーバへ送信されないため、他ユーザのブラウザからは読めない。
  // 一度読み込んだら sessionStorage に保持し、SSE用にCookieにも載せる。
  const TOKEN = (() => {
    const m = /(?:^|[#&])token=([^&]+)/.exec(location.hash || "");
    const t = m ? decodeURIComponent(m[1]) : "";
    if (t) {
      try {
        sessionStorage.setItem("nexus_token", t);
      } catch {
        /* プライベートモード等では無視 */
      }
      return t;
    }
    try {
      return sessionStorage.getItem("nexus_token") || "";
    } catch {
      return "";
    }
  })();
  if (TOKEN) {
    // EventSource はヘッダを付けられないため Cookie を使う。
    document.cookie = `nexus_token=${encodeURIComponent(TOKEN)}; path=/; SameSite=Strict`;
  } else {
    console.warn(
      "[nexus-bridge] no token: append #token=... to the URL " +
        "(or run with NEXUS_BRIDGE_INSECURE=1)",
    );
  }
  function authHeaders() {
    return TOKEN ? { "X-Nexus-Token": TOKEN } : {};
  }

  async function refreshWindows() {
    try {
      const r = await fetch(`${BASE}/api/windows`, { headers: authHeaders() });
      if (r.ok) cache.windows = await r.json();
    } catch (err) {
      /* 起動直後などは失敗しうる。次回に持ち越し */
    }
  }

  async function refreshOutput() {
    try {
      const r = await fetch(`${BASE}/api/output`, { headers: authHeaders() });
      if (r.ok) cache.output = await r.json();
    } catch (err) {
      /* 同上 */
    }
    try {
      const r = await fetch(`${BASE}/api/outputs`, { headers: authHeaders() });
      if (r.ok) cache.outputs = await r.json();
    } catch (err) {
      /* 同上 */
    }
    if (!cache.outputs.length && cache.output.w) {
      cache.outputs = [{ name: "nexus-winit-0", x: 0, y: 0, ...cache.output }];
    }
  }

  function dispatch(e) {
    for (const cb of handlers[e.type] || []) {
      try {
        cb(e);
      } catch (err) {
        console.error("[nexus-bridge] handler error:", err);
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

  function connectEvents() {
    const es = new EventSource(`${BASE}/events`);
    // 最新一覧を取り直してからサンプル側ハンドラへ (stale防止)
    es.onmessage = async (msg) => {
      let e;
      try {
        e = JSON.parse(msg.data);
      } catch {
        return;
      }
      await refreshWindows();
      dispatch(e);
    };
    es.onerror = () => {
      // EventSourceが自動再接続する。ログは控えめに。
    };
  }

  async function post(path, body) {
    try {
      const r = await fetch(`${BASE}${path}`, {
        method: "POST",
        headers: { "Content-Type": "text/plain", ...authHeaders() },
        body: JSON.stringify(body),
      });
      return r.ok;
    } catch {
      return false;
    }
  }

  async function getJson(path, fallback) {
    try {
      const r = await fetch(`${BASE}${path}`, { headers: authHeaders() });
      if (r.ok) return await r.json();
    } catch {
      /* 無視してfallback */
    }
    return fallback;
  }

  globalThis.Nexus = {
    version: () => getJson("/api/version", { api: "1", compositor: "unknown" }),
    capabilities: () => getJson("/api/capabilities", []),
    ready() {
      return Promise.resolve();
    },
    log(msg) {
      console.log("[nexus]", String(msg));
    },
    // 直近取得のキャッシュを同期返却する (stale-while-revalidate)。
    windows() {
      return cache.windows.map((w) => ({ ...w }));
    },
    output() {
      return { ...cache.output };
    },
    outputs() {
      return cache.outputs.map((o) => ({ ...o }));
    },
    spawn(cmd) {
      post("/api/spawn", { cmd: String(cmd) });
      // 一覧はSSEイベントで追従する。即時性が要る場面用に裏でも更新。
      setTimeout(refreshWindows, 500);
      return Promise.resolve(true);
    },
    closeActive() {
      return post("/api/close", {});
    },
    focus(id) {
      return post("/api/focus", { id: Number(id) | 0 });
    },
    configure(obj) {
      return post("/api/configure", obj ?? {});
    },
    sleep(ms) {
      return new Promise((resolve) => setTimeout(resolve, ms));
    },
    setKeybinds(table) {
      return post("/api/keybinds", table ?? []);
    },
    setOverlay(html) {
      return post("/api/overlay", { html: String(html ?? "") });
    },
    // カスタムタイル (E-1c)。spec=null で削除。
    setTile(id, spec) {
      return post("/api/tile", { id: String(id ?? ""), spec: spec ?? null });
    },
    // 出力名ごとの専用タイル (マルチモニタ)。spec=null で専用定義を削除。
    setTileFor(output, id, spec) {
      return post("/api/tile-for", {
        output: String(output ?? ""),
        id: String(id ?? ""),
        spec: spec ?? null,
      });
    },
    relayout() {
      return post("/api/relayout", {});
    },
    setMarks(marks) {
      return post("/api/marks", marks ?? []);
    },
    apps: {
      list: () => getJson("/api/apps", []),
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
      launch: (id) => post("/api/launch", { id: String(id) }),
      categories: async () => {
        const all = await globalThis.Nexus.apps.list();
        return [...new Set(all.flatMap((a) => a.categories || []))].sort();
      },
    },
    // 共有テーマを更新する (差分)。scene は `var(--nexus-*)` で参照する。
    setTheme(patch) {
      return post("/api/theme", patch ?? {});
    },
    // 出力別テーマを更新する (global への相対差分)。
    setThemeFor(output, patch) {
      return post("/api/theme-for", { output: String(output ?? ""), theme: patch ?? {} });
    },
    theme: {
      // 現在のテーマ。`{global:{...}, perOutput:{...}}` の形。
      get: () => getJson("/api/theme", { global: { dark: true }, perOutput: {} }),
      set(patch) {
        return post("/api/theme", patch ?? {});
      },
      setFor(output, patch) {
        return post("/api/theme-for", { output: String(output ?? ""), theme: patch ?? {} });
      },
      on,
    },
    // 通知 / OSD (E-5)。
    notify(spec) {
      return post("/api/notify", spec ?? {});
    },
    dismissNotification(id) {
      return post("/api/notify/dismiss", { id: String(id ?? "") });
    },
    notifications() {
      return getJson("/api/notifications", { items: [], count: 0 });
    },
    // 通知ゾーン (通知が出る場所) の矩形。出力ごとの logical px。
    notificationZone() {
      return getJson("/api/notification-zone", {
        outputs: [],
        width: 360,
        height: 64,
        margin: 16,
        hint: true,
      });
    },
    stats: {
      cpu: () => getJson("/api/stats/cpu", { usage: 0 }),
      memory: () => getJson("/api/stats/memory", { totalKb: 0, availKb: 0 }),
      battery: () =>
        getJson("/api/stats/battery", {
          present: false,
          capacity: null,
          status: "",
          ac: false,
        }),
      network: () =>
        getJson("/api/stats/network", {
          wifi: false,
          connected: false,
          interface: "",
          signal: null,
          wired: false,
          online: false,
        }),
    },
    on,
  };

  globalThis.__nexus_dispatch = (events) => {
    for (const e of events) dispatch(e);
  };
  globalThis.__nexus_request_layout = () => null;

  // 初回スナップショット取得後に再描画させるための合図。
  // サンプル側は window-opened/closed と併せて購読すること。
  refreshWindows()
    .then(refreshOutput)
    .then(() => dispatch({ type: "bridge-ready" }))
    .catch(() => dispatch({ type: "bridge-ready" }));
  connectEvents();
  console.log("[nexus-bridge] connected to compositor bridge");
})();
