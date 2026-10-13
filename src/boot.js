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
    // [{ id, x, y, w, h, active }] を返す
    windows() {
      return JSON.parse(ops.op_nexus_windows());
    },
    // { w, h } を返す
    output() {
      return JSON.parse(ops.op_nexus_output());
    },
    closeActive() {
      return ops.op_nexus_close_active();
    },
    focus(id) {
      return ops.op_nexus_focus(Number(id) | 0);
    },
    // 描画機能などのON/OFF。例: Nexus.configure({ cursor: false })
    // 省略したキーは現状維持、未知のキーは無視される。
    configure(obj) {
      return ops.op_nexus_configure(JSON.stringify(obj ?? {}));
    },
    // 非同期タイマ (ms)。Promiseを返す。
    // 例: await Nexus.sleep(100)
    sleep(ms) {
      return ops.op_nexus_sleep(ms | 0);
    },
    // 宣言的キーバインド表の登録。
    // 例: Nexus.setKeybinds([{ mods: ["logo"], code: 28, action: "spawn:foot" }])
    // 空配列でRust内蔵既定に戻る。
    setKeybinds(table) {
      return ops.op_nexus_keybinds(JSON.stringify(table ?? []));
    },
    // オーバーレイHTML差し替え。空文字で内蔵既定に戻す。
    setOverlay(html) {
      return ops.op_nexus_overlay_set(String(html ?? ""));
    },
    // 宣言的キーバインド表の登録。
    // 例: Nexus.setKeybinds([{ mods: ["logo"], code: 28, action: "spawn:foot" }])
    // mods: logo/super, ctrl/control, alt, shift の配列 (列挙分が全て押下で発火)。
    // code: XKBキーコード。action: spawn:<cmd>/close/focus-next/focus-prev/reload/quit。
    setKeybinds(table) {
      return ops.op_nexus_keybinds(JSON.stringify(table ?? []));
    },
    on(type, cb) {
      if (typeof cb !== "function") throw new TypeError("callback must be a function");
      (handlers[type] ||= []).push(cb);
    },
  };

  // Rust側からイベント配列を受けて配送する。Rustが必要時のみ呼ぶ。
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

  // 設定リロード時に購読を作り直すためのリセット
  // (設定ファイル側のon()登録はこの後に再実行される)
  globalThis.__nexus_reset_handlers = () => {
    for (const k of Object.keys(handlers)) delete handlers[k];
  };

  // Rust側からのレイアウト要求を受け、設定の__nexus_on_layoutがあれば
  // 結果をop経由で返す。なければ何も返さない (Rustが内蔵グリッドにフォールバック)。
  globalThis.__nexus_request_layout = (windows, output) => {
    if (typeof globalThis.__nexus_on_layout === "function") {
      try {
        const r = globalThis.__nexus_on_layout(windows, output);
        Deno.core.ops.op_nexus_layout_result(JSON.stringify(r ?? null));
      } catch (err) {
        Nexus.log("layout error: " + err);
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

  console.log("[nexus:js] boot ok");
})();
