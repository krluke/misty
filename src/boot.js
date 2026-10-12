// Nexus Compositor組み込みJSの初期化スクリプト。
// Rust側の ops (op_nexus_*) の上に薄い Nexus API とイベント配送を載せる。
// 非同期は使わない (Phase 2.1時点では同期opのみ)。
(function () {
  const handlers = {};

  const ops = Deno.core.ops;

  globalThis.Nexus = {
    log(msg) {
      ops.op_nexus_log(String(msg));
    },
    // クライアント起動をRust側に依頼する (非同期に実行される)
    spawn(cmd) {
      return ops.op_nexus_spawn(String(cmd));
    },
    // [{ id }] を返す
    windows() {
      return JSON.parse(ops.op_nexus_windows());
    },
    closeActive() {
      return ops.op_nexus_close_active();
    },
    focus(id) {
      return ops.op_nexus_focus(Number(id) | 0);
    },
    on(type, cb) {
      if (typeof cb !== "function") throw new TypeError("callback must be a function");
      (handlers[type] ||= []).push(cb);
    },
  };

  // Rust側からイベント配列を受けて配送する。Rustが毎ループの必要時のみ呼ぶ。
  globalThis.__nexus_dispatch = (events) => {
    for (const e of events) {
      const list = handlers[e.type] || [];
      for (const cb of list) {
        try {
          cb(e);
        } catch (err) {
          Nexus.log("handler error: " + err);
        }
      }
    }
  };

  globalThis.console = {
    log(...args) {
      Nexus.log(args.map(String).join(" "));
    },
    error(...args) {
      Nexus.log("[error] " + args.map(String).join(" "));
    },
  };

  // デフォルトの控えめな購読例 (Phase 3で本格的なUI/レイアウトに育てる)
  Nexus.on("window-opened", (e) => console.log(`[nexus:js] window opened: id=${e.id}`));
  Nexus.on("window-closed", (e) => console.log(`[nexus:js] window closed: id=${e.id}`));

  console.log("[nexus:js] boot ok");
})();
