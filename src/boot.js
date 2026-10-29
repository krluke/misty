// Nexus Compositor組み込みJSの初期化スクリプト。
// Rust側の ops (op_nexus_*) の上に Nexus API とイベント配送を載せる。
//
// 設計原則:
// - 操作系はすべて非同期 (Promise)。スナップショット参照系は同期
// - on() は解除関数を返す
(function () {
  const handlers = {};
  // setInterval で登録したタイマ。リロード時に全て停止する。
  const timers = new Set();

  const ops = Deno.core.ops;
  const immediate = (v) => Promise.resolve().then(() => v);

  globalThis.Nexus = {
    // -- 0. コア --
    version() {
      return immediate(JSON.parse(ops.op_nexus_version()));
    },
    capabilities() {
      return immediate(JSON.parse(ops.op_nexus_capabilities()));
    },
    ready() {
      return Promise.resolve();
    },
    log(msg) {
      ops.op_nexus_log(String(msg));
    },
    // 環境変数を読む (未設定は null)。設定スクリプトの挙動切替に使う。
    env(name) {
      const v = ops.op_nexus_env(String(name));
      return v === "" ? null : v;
    },
    // -- 同期スナップショット --
    windows() {
      return JSON.parse(ops.op_nexus_windows());
    },
    output() {
      return JSON.parse(ops.op_nexus_output());
    },
    outputs() {
      return JSON.parse(ops.op_nexus_outputs());
    },
    modifiers() {
      return JSON.parse(ops.op_nexus_keyboard());
    },
    // -- 非同期操作 --
    spawn(cmd) {
      return immediate(ops.op_nexus_spawn(String(cmd)));
    },
    closeActive() {
      return immediate(ops.op_nexus_close_active());
    },
    close(id) {
      if (id === undefined || id === null) {
        return immediate(ops.op_nexus_close_active());
      }
      return immediate(ops.op_nexus_close(Number(id) >>> 0));
    },
    focus(id) {
      return immediate(ops.op_nexus_focus(Number(id) >>> 0));
    },
    blur() {
      return immediate(ops.op_nexus_blur());
    },
    configure(obj) {
      return immediate(ops.op_nexus_configure(JSON.stringify(obj ?? {})));
    },
    sleep(ms) {
      return ops.op_nexus_sleep(ms | 0);
    },
    // 定期実行。解除関数を返す。設定リロード時には全て自動停止する
    // (旧設定のループが残り続けるのを防ぐ)。0以下は無効。
    setInterval(fn, ms) {
      if (typeof fn !== "function") {
        throw new TypeError("callback must be a function");
      }
      const period = Math.max(1, ms | 0);
      const h = { cancelled: false };
      timers.add(h);
      (async () => {
        for (;;) {
          await ops.op_nexus_sleep(period);
          if (h.cancelled) break;
          try {
            fn();
          } catch (err) {
            Nexus.log("interval error: " + err);
          }
        }
      })();
      return () => {
        h.cancelled = true;
        timers.delete(h);
      };
    },
    setKeybinds(table) {
      return immediate(ops.op_nexus_keybinds(JSON.stringify(table ?? [])));
    },
    setOverlay(html) {
      return immediate(ops.op_nexus_overlay_set(String(html ?? "")));
    },
    setInputPolicy(obj) {
      return immediate(ops.op_nexus_input_policy(JSON.stringify(obj ?? {})));
    },
    setInputCapture(obj) {
      return immediate(ops.op_nexus_input_capture(JSON.stringify(obj ?? {})));
    },
    setWindowRules(rules) {
      return immediate(ops.op_nexus_window_rules(JSON.stringify(rules ?? [])));
    },
    setWindowFlags(id, obj) {
      return immediate(
        ops.op_nexus_window_flags(JSON.stringify({ ...(obj ?? {}), id: Number(id) >>> 0 })),
      );
    },
    setWorkspace(index) {
      return immediate(ops.op_nexus_set_workspace(Number(index) | 0));
    },
    hitTest(x, y) {
      return JSON.parse(ops.op_nexus_hit_test(Number(x) || 0, Number(y) || 0));
    },
    relayout() {
      return immediate(ops.op_nexus_relayout());
    },
    setMarks(marks, opts) {
      const payload =
        opts && opts.camera
          ? { marks: marks ?? [], camera: opts.camera }
          : (marks ?? []);
      return immediate(ops.op_nexus_marks(JSON.stringify(payload)));
    },
    // -- 3. アプリ --
    apps: {
      list() {
        return immediate(JSON.parse(ops.op_nexus_apps()));
      },
      async search(query) {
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
      launch(id) {
        return immediate(ops.op_nexus_launch(String(id)));
      },
      async categories() {
        const all = await globalThis.Nexus.apps.list();
        return [...new Set(all.flatMap((a) => a.categories || []))].sort();
      },
    },
    // -- 17. テーマ (v1: 静的既定+購読の枠) --
    theme: {
      get() {
        return immediate(JSON.parse(ops.op_nexus_theme()));
      },
      on(type, cb) {
        if (typeof cb !== "function") throw new TypeError("callback must be a function");
        ((handlers[`theme:${type}`] ||= []).push(cb));
        return () => {
          const list = handlers[`theme:${type}`] || [];
          const i = list.indexOf(cb);
          if (i >= 0) list.splice(i, 1);
        };
      },
    },
    // -- 14. システム状態 --
    stats: {
      cpu() {
        return immediate(JSON.parse(ops.op_nexus_stats_cpu()));
      },
      memory() {
        return immediate(JSON.parse(ops.op_nexus_stats_memory()));
      },
    },
    on(type, cb) {
      if (typeof cb !== "function") throw new TypeError("callback must be a function");
      ((handlers[type] ||= []).push(cb));
      return () => {
        const list = handlers[type] || [];
        const i = list.indexOf(cb);
        if (i >= 0) list.splice(i, 1);
      };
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
  // フック関数 (`__nexus_on_*`) も削除し、旧設定の残留を防ぐ
  // (未定義時はRust既定にフォールバックする)
  globalThis.__nexus_reset_handlers = () => {
    // setInterval のループを確実に停止する (旧設定のタイマ残りを防ぐ)。
    for (const h of timers) h.cancelled = true;
    timers.clear();
    for (const k of Object.keys(handlers)) delete handlers[k];
    for (const k of Object.keys(globalThis)) {
      if (k.startsWith("__nexus_on_")) {
        try {
          delete globalThis[k];
        } catch (_) {
          globalThis[k] = undefined;
        }
      }
    }
  };

  // 汎用フック呼び出し (Rust→JS)。`__nexus_on_<name>(...args)` があれば
  // 呼び、戻りを `op_nexus_hook_result` で返す。未定義・例外時は何も返さない。
  globalThis.__nexus_hook = (name, ...args) => {
    const fn = globalThis["__nexus_on_" + name];
    if (typeof fn === "function") {
      try {
        const r = fn(...args);
        Deno.core.ops.op_nexus_hook_result(name, JSON.stringify(r ?? null));
      } catch (err) {
        Nexus.log(name + " hook error: " + err);
      }
    }
  };

  // Rust側からのレイアウト要求を受け、設定の__nexus_on_layoutがあれば
  // 結果をop経由で返す。なければ何も返さない (Rustが内蔵グリッドにフォールバック)。
  // 第3引数は出力一覧 (マルチ出力足場。単一時は1件)。
  globalThis.__nexus_request_layout = (windows, output, outputs) => {
    if (typeof globalThis.__nexus_on_layout === "function") {
      try {
        const r = globalThis.__nexus_on_layout(windows, output, outputs);
        Deno.core.ops.op_nexus_layout_result(JSON.stringify(r ?? null));
      } catch (err) {
        Nexus.log("layout error: " + err);
      }
    }
  };

  // Rust側からの個別トランジション問い合わせを受け、設定の
  // __nexus_on_transition(kind, win)があれば結果をop経由で返す。
  // kindは "open" | "move"。返値は {duration,easing,fade,slide} (省略可)。
  // 未定義・null時はRustが全体設定を使う。
  globalThis.__nexus_request_transition = (kind, win) => {
    if (typeof globalThis.__nexus_on_transition === "function") {
      try {
        const r = globalThis.__nexus_on_transition(kind, win);
        Deno.core.ops.op_nexus_transition_result(JSON.stringify(r ?? null));
      } catch (err) {
        Nexus.log("transition error: " + err);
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
