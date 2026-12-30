// Misty Compositor組み込みJSの初期化スクリプト。
// Rust側の ops (op_misty_*) の上に Misty API とイベント配送を載せる。
//
// 設計原則:
// - 操作系はすべて非同期 (Promise)。スナップショット参照系は同期
// - on() は解除関数を返す
(function () {
  const handlers = {};
  // setInterval で登録したタイマ。リロード時に全て停止する。
  const timers = new Set();
  // Misty.onFrame で登録した毎フレームコールバック。リロード時に全解除する。
  const frameHandlers = new Set();
  // アニメーションtimelineの完了待ち (ID → resolve)。
  const timelineWaiters = new Map();
  // timelineの自動採番。
  let timelineSeq = 0;

  const ops = Deno.core.ops;
  const immediate = (v) => Promise.resolve().then(() => v);

  // イージング関数を解決する (名前 または 関数)。0..1 を受けて 0..1 を返す。
  function cubicBezierEase(x1, y1, x2, y2) {
    const coord = (t, a1, a2) => {
      const u = 1 - t;
      return 3 * u * u * t * a1 + 3 * u * t * t * a2 + t * t * t;
    };
    return (t) => {
      if (t <= 0) return 0;
      if (t >= 1) return 1;
      let guess = t;
      for (let i = 0; i < 8; i++) {
        const x = coord(guess, x1, x2) - t;
        if (Math.abs(x) < 1e-6) break;
        const u = 1 - guess;
        const dx = 3 * u * u * x1 + 6 * u * guess * (x2 - x1) + 3 * guess * guess * (1 - x2);
        if (Math.abs(dx) < 1e-6) break;
        guess = Math.min(1, Math.max(0, guess - x / dx));
      }
      if (Math.abs(coord(guess, x1, x2) - t) > 1e-4) {
        let lo = 0;
        let hi = 1;
        for (let i = 0; i < 32; i++) {
          guess = (lo + hi) / 2;
          const x = coord(guess, x1, x2);
          if (Math.abs(x - t) < 1e-5) break;
          if (x < t) lo = guess;
          else hi = guess;
        }
      }
      return coord(guess, y1, y2);
    };
  }
  function easeFn(name) {
    if (typeof name === "function") return name;
    const raw = String(name ?? "linear").trim().toLowerCase();
    const bezier = /^cubic-bezier\(([^)]+)\)$/.exec(raw);
    if (bezier) {
      const parts = bezier[1].split(",").map((part) => Number(part.trim()));
      if (
        parts.length === 4 &&
        parts.every((n) => Number.isFinite(n)) &&
        parts[0] >= 0 && parts[0] <= 1 &&
        parts[2] >= 0 && parts[2] <= 1
      ) {
        return cubicBezierEase(parts[0], parts[1], parts[2], parts[3]);
      }
    }
    const k = raw.replace(/[^a-z]/g, "");
    const inout = (t) => (t < 0.5 ? 2 * t * t : 1 - 2 * (1 - t) * (1 - t));
    const cubicInOut = (t) =>
      t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
    const map = {
      linear: (t) => t,
      in: (t) => t * t,
      out: (t) => t * (2 - t),
      inout,
      easein: (t) => t * t,
      easeout: (t) => t * (2 - t),
      easeinout: inout,
      quadin: (t) => t * t,
      quadout: (t) => t * (2 - t),
      quadinout: inout,
      cubicin: (t) => t * t * t,
      cubicout: (t) => 1 - Math.pow(1 - t, 3),
      cubicinout: cubicInOut,
      sinein: (t) => 1 - Math.cos((t * Math.PI) / 2),
      sineout: (t) => Math.sin((t * Math.PI) / 2),
      sineinout: (t) => -(Math.cos(Math.PI * t) - 1) / 2,
      backin: (t) => {
        const c1 = 1.70158;
        const c3 = c1 + 1;
        return c3 * t * t * t - c1 * t * t;
      },
      backout: (t) => {
        const c1 = 1.70158;
        const c3 = c1 + 1;
        return 1 + c3 * Math.pow(t - 1, 3) + c1 * Math.pow(t - 1, 2);
      },
    };
    return map[k] || map.linear;
  }

  globalThis.Misty = {
    // -- 0. コア --
    version() {
      return immediate(JSON.parse(ops.op_misty_version()));
    },
    capabilities() {
      return immediate(JSON.parse(ops.op_misty_capabilities()));
    },
    ready() {
      return Promise.resolve();
    },
    // ログ出力。`Misty.log("warn", "詳細")` のようにレベル+可変引数も受け付ける。
    // 第1引数が level でない場合はメッセージ本体として扱う (後方互換)。
    log(level, ...args) {
      const levels = ["error", "warn", "info", "debug"];
      const lv = levels.includes(String(level)) ? String(level) : "info";
      const parts = args.length > 0 ? args : [level];
      const text = parts
        .map((v) => (typeof v === "string" ? v : JSON.stringify(v)))
        .join(" ");
      ops.op_misty_log(lv, text);
    },
    // 環境変数を読む (未設定は null)。設定スクリプトの挙動切替に使う。
    env(name) {
      return ops.op_misty_env(String(name ?? ""));
    },
    // 視差効果を減らす設定 (`MISTY_REDUCE_MOTION=1`)。
    // テンプレートはアニメ/トランジションを抑制する判断に使う。
    reducedMotion() {
      return ops.op_misty_env("MISTY_REDUCE_MOTION") === "1";
    },
    // Rust側が保持するアニメーション設定 (reduceMotion・easing・予算)。
    animationState() {
      try {
        return JSON.parse(ops.op_misty_animation_state());
      } catch (_) {
        return {};
      }
    },
    // -- 同期スナップショット --
    windows() {
      return JSON.parse(ops.op_misty_windows());
    },
    workspace() {
      return Number(ops.op_misty_workspace()) || 0;
    },
    output() {
      return JSON.parse(ops.op_misty_output());
    },
    outputs() {
      return JSON.parse(ops.op_misty_outputs());
    },
    modifiers() {
      return JSON.parse(ops.op_misty_keyboard());
    },
    // -- 非同期操作 --
    spawn(cmd) {
      return immediate(ops.op_misty_spawn(String(cmd)));
    },
    closeActive() {
      return immediate(ops.op_misty_close_active());
    },
    close(id) {
      if (id === undefined || id === null) {
        return immediate(ops.op_misty_close_active());
      }
      return immediate(ops.op_misty_close(Number(id) >>> 0));
    },
    focus(id) {
      return immediate(ops.op_misty_focus(Number(id) >>> 0));
    },
    blur() {
      return immediate(ops.op_misty_blur());
    },
    configure(obj) {
      return immediate(ops.op_misty_configure(JSON.stringify(obj ?? {})));
    },
    sleep(ms) {
      return ops.op_misty_sleep(ms | 0);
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
          await ops.op_misty_sleep(period);
          if (h.cancelled) break;
          try {
            fn();
          } catch (err) {
            Misty.log("interval error: " + err);
          }
        }
      })();
      return () => {
        h.cancelled = true;
        timers.delete(h);
      };
    },
    // 毎フレーム (refresh間隔) に呼ばれる。解除関数を返す。
    // 1件でも登録されている間はCompositorが連続描画する。
    onFrame(cb) {
      if (typeof cb !== "function") {
        throw new TypeError("callback must be a function");
      }
      frameHandlers.add(cb);
      ops.op_misty_set_frame_active(1);
      return () => {
        frameHandlers.delete(cb);
        if (frameHandlers.size === 0) ops.op_misty_set_frame_active(0);
      };
    },
    // イージング関数を返す (名前 or 関数をそのまま)。
    ease(name) {
      return easeFn(name);
    },
    // 時間ベース補間。from→to を ms かけて動かし、最終値を resolve する。
    // opts: { easing, onUpdate(v, t, dt), onComplete(v) }
    tween(from, to, ms, opts) {
      const o = opts || {};
      const easing = easeFn(o.easing);
      const dur = Math.max(1, Number(ms) | 0);
      const f = Number(from) || 0;
      const t = Number(to) || 0;
      // reduceMotion: 補間せず最終値を即時返す。
      if (globalThis.Misty.reducedMotion() || globalThis.Misty.animationState().reduceMotion) {
        if (o.onUpdate) {
          try {
            o.onUpdate(t, 1, dur);
          } catch (err) {
            globalThis.Misty.log("tween error: " + err);
          }
        }
        if (o.onComplete) {
          try {
            o.onComplete(t);
          } catch (err) {
            globalThis.Misty.log("tween error: " + err);
          }
        }
        return Promise.resolve(t);
      }
      return new Promise((resolve) => {
        let start = null;
        let last = null;
        const off = globalThis.Misty.onFrame((now) => {
          if (start === null) {
            start = now;
            last = now;
          }
          const p = Math.min(1, (now - start) / dur);
          const v = f + (t - f) * easing(p);
          if (o.onUpdate) {
            try {
              o.onUpdate(v, p, now - last);
            } catch (err) {
              globalThis.Misty.log("tween error: " + err);
            }
          }
          last = now;
          if (p >= 1) {
            off();
            if (o.onComplete) {
              try {
                o.onComplete(v);
              } catch (err) {
                globalThis.Misty.log("tween error: " + err);
              }
            }
            resolve(v);
          }
        });
      });
    },
    setKeybinds(table) {
      return immediate(ops.op_misty_keybinds(JSON.stringify(table ?? [])));
    },
    // アニメーションtimeline。1つのtimelineで複数のscene (overlay / layer、
    // 異なる出力) を横断してCSS propertyを動かせる。
    //
    // spec: {
    //   id?: string,
    //   tracks: [{
    //     output?: string, layer?: string, selector: string, prop: string,
    //     from: number, to: number, unit?: string,
    //     duration?: number, delay?: number, easing?: string,
    //   }],
    // }
    //
    // 補間・frame budget・動的品質はRust側が行う。完了時にPromiseが
    // timeline IDで解決する (`timeline-done` イベントも発火する)。
    timeline(spec) {
      const s = spec || {};
      const id = String(s.id ?? `timeline-${++timelineSeq}`);
      const tracks = Array.isArray(s.tracks) ? s.tracks : [];
      return new Promise((resolve) => {
        timelineWaiters.set(id, resolve);
        ops.op_misty_timeline(JSON.stringify({ id, tracks }));
      });
    },
    // timelineを中断する (最終値は適用しない)。
    cancelTimeline(id) {
      const key = String(id ?? "");
      timelineWaiters.delete(key);
      return immediate(ops.op_misty_cancel_timeline(key));
    },
    // DOM変更 (Blitzの文書を直接編集する)。セレクタは "#id"/".class" 等。
    // 戻り値は Promise<boolean>: true=適用, false=セレクタ不一致/変化なし。
    // (適用はメインループで行うため、結果は次のフレームで確定する)
    dom: {
      request(payload, output) {
        if (output !== undefined && output !== null) payload.output = String(output);
        return ops.op_misty_dom(JSON.stringify(payload));
      },
      setStyle(selector, prop, value, output) {
        return this.request(
          { op: "setStyle", selector: String(selector), prop: String(prop), value: String(value) },
          output,
        );
      },
      setText(selector, text, output) {
        return this.request({ op: "setText", selector: String(selector), text: String(text) }, output);
      },
      setHtml(selector, html, output) {
        return this.request({ op: "setHtml", selector: String(selector), html: String(html) }, output);
      },
      setAttribute(selector, name, value, output) {
        return this.request(
          { op: "setAttribute", selector: String(selector), name: String(name), value: String(value) },
          output,
        );
      },
      removeAttribute(selector, name, output) {
        return this.request({ op: "removeAttribute", selector: String(selector), name: String(name) }, output);
      },
      addClass(selector, className, output) {
        return this.request({ op: "addClass", selector: String(selector), class: String(className) }, output);
      },
      removeClass(selector, className, output) {
        return this.request({ op: "removeClass", selector: String(selector), class: String(className) }, output);
      },
      toggleClass(selector, className, output) {
        return this.request({ op: "toggleClass", selector: String(selector), class: String(className) }, output);
      },
      focus(selector, output) {
        return this.request({ op: "focus", selector: String(selector) }, output);
      },
      scrollBy(selector, dx, dy, output) {
        return this.request(
          { op: "scrollBy", selector: String(selector), dx: Number(dx) || 0, dy: Number(dy) || 0 },
          output,
        );
      },
    },
    setOverlay(html) {
      return immediate(ops.op_misty_overlay_set(String(html ?? "")));
    },
    // 出力名ごとの専用オーバーレイ (マルチモニタ)。
    setOverlayFor(output, html) {
      return immediate(ops.op_misty_overlay_set_for(String(output ?? ""), String(html ?? "")));
    },
    // 出力別layer (バー/パネル)。spec=null で削除。
    // spec: { html, anchor: "top"|"bottom"|"left"|"right", size, input, z }
    setLayer(id, spec) {
      const key = String(id ?? "");
      const body = spec === null || spec === undefined ? "null" : JSON.stringify(spec);
      return immediate(ops.op_misty_layer_set(key, body));
    },
    // 出力名ごとの専用layer (マルチモニタ)。spec=null で専用定義を削除し global へ戻る。
    setLayerFor(output, id, spec) {
      const key = String(id ?? "");
      const body = spec === null || spec === undefined ? "null" : JSON.stringify(spec);
      return immediate(ops.op_misty_layer_set_for(String(output ?? ""), key, body));
    },
    // -- カスタムタイル (E-1c) --
    // spec: { html, rect: {x, y, w, h}, input, z }
    //   rect は出力 local の logical px。タイルは窓より背面に描画される。
    //   input 既定 false (窓のクリックを奪わない)。spec=null で削除。
    setTile(id, spec) {
      const key = String(id ?? "");
      const body = spec === null || spec === undefined ? "null" : JSON.stringify(spec);
      return immediate(ops.op_misty_tile_set(key, body));
    },
    // 出力名ごとの専用タイル (マルチモニタ)。spec=null で専用定義を削除し global へ戻る。
    setTileFor(output, id, spec) {
      const key = String(id ?? "");
      const body = spec === null || spec === undefined ? "null" : JSON.stringify(spec);
      return immediate(ops.op_misty_tile_set_for(String(output ?? ""), key, body));
    },
    setInputPolicy(obj) {
      return immediate(ops.op_misty_input_policy(JSON.stringify(obj ?? {})));
    },
    // 共有テーマを更新する (差分)。scene は `var(--misty-*)` で参照する。
    setTheme(patch) {
      return immediate(ops.op_misty_theme_set(JSON.stringify(patch ?? {})));
    },
    // 出力別テーマを更新する (global への相対差分)。
    setThemeFor(output, patch) {
      return immediate(
        ops.op_misty_theme_set_for(String(output ?? ""), JSON.stringify(patch ?? {})),
      );
    },
    setInputCapture(obj) {
      return immediate(ops.op_misty_input_capture(JSON.stringify(obj ?? {})));
    },
    setWindowRules(rules) {
      return immediate(ops.op_misty_window_rules(JSON.stringify(rules ?? [])));
    },
    setWindowFlags(id, obj) {
      return immediate(
        ops.op_misty_window_flags(JSON.stringify({ ...(obj ?? {}), id: Number(id) >>> 0 })),
      );
    },
    setWorkspace(index) {
      return immediate(ops.op_misty_set_workspace(Number(index) | 0));
    },
    hitTest(x, y) {
      return JSON.parse(ops.op_misty_hit_test(Number(x) || 0, Number(y) || 0));
    },
    relayout() {
      return immediate(ops.op_misty_relayout());
    },
    setMarks(marks, opts) {
      const payload =
        opts && opts.camera
          ? { marks: marks ?? [], camera: opts.camera }
          : (marks ?? []);
      return immediate(ops.op_misty_marks(JSON.stringify(payload)));
    },
    // 開発用インスペクタ HUD の表示切替 (テンプレートのデバッグ用)。
    setInspect(enabled) {
      return immediate(ops.op_misty_set_inspect(enabled ? 1 : 0));
    },
    // テンプレート固有状態の永続化 (`$XDG_STATE_HOME/misty/<template>.json`)。
    saveState(obj) {
      return immediate(ops.op_misty_state_save(JSON.stringify(obj ?? {})));
    },
    loadState() {
      const s = ops.op_misty_state_load();
      if (!s) return null;
      try {
        return JSON.parse(s);
      } catch {
        return null;
      }
    },
    // Template 固有の状態を外部 UI / WebDesk host へ公開する。
    // 最新値は GET /api/template/state と SSE `template-state` で観測できる。
    publishTemplateState(state) {
      return immediate(ops.op_misty_template_state_publish(JSON.stringify(state ?? null)));
    },
    // -- 18. レイアウトヘルパ (`__misty_on_layout` のボイラープレート削減) --
    // 使い方:
    //   globalThis.__misty_on_layout = (w, out) => Misty.layout.columns(w, out, { gap: 8 });
    layout: {
      _p(w, x, y, ww, hh) {
        return {
          id: w.id,
          x: Math.round(x),
          y: Math.round(y),
          w: Math.max(1, Math.round(ww)),
          h: Math.max(1, Math.round(hh)),
        };
      },
      // Output layout base region: use the usable area (exclusive zones such
      // as a Waybar bar removed) when the output object provides it. Plain
      // `{w,h}` objects still mean the full output at local (0,0).
      _region(output) {
        const src = output || {};
        if (
          src.usable &&
          Number.isFinite(src.usable.x) &&
          Number.isFinite(src.usable.y) &&
          Number.isFinite(src.usable.w) &&
          Number.isFinite(src.usable.h)
        ) {
          return { x: src.usable.x, y: src.usable.y, w: src.usable.w, h: src.usable.h };
        }
        if (
          Number.isFinite(src.usableX) &&
          Number.isFinite(src.usableY) &&
          Number.isFinite(src.usableW) &&
          Number.isFinite(src.usableH)
        ) {
          return { x: src.usableX, y: src.usableY, w: src.usableW, h: src.usableH };
        }
        return { x: 0, y: 0, w: Number.isFinite(src.w) ? src.w : 0, h: Number.isFinite(src.h) ? src.h : 0 };
      },
      // グリッドの1セル矩形 (col,row は 0..cols-1 / 0..rows-1)。
      // Marks や配置計算の共通化に使う: {x,y,w,h}。
      cell(col, row, opts, output) {
        const m = opts.margin ?? 0;
        const gap = opts.gap ?? 0;
        const cols = Math.max(1, opts.cols ?? 1);
        const rows = Math.max(1, opts.rows ?? 1);
        const r = Misty.layout._region(output);
        const cw = (r.w - 2 * m - gap * (cols - 1)) / cols;
        const ch = (r.h - 2 * m - gap * (rows - 1)) / rows;
        return {
          x: Math.round(r.x + m + col * (cw + gap)),
          y: Math.round(r.y + m + row * (ch + gap)),
          w: Math.max(1, Math.round(cw)),
          h: Math.max(1, Math.round(ch)),
        };
      },
      // 全セルの矩形配列 [{col,row,x,y,w,h}]。
      cells(opts, output) {
        const cols = Math.max(1, opts.cols ?? 1);
        const rows = Math.max(1, opts.rows ?? 1);
        const out = [];
        for (let r = 0; r < rows; r++) {
          for (let c = 0; c < cols; c++) {
            out.push({ col: c, row: r, ...Misty.layout.cell(c, r, { ...opts, cols, rows }, output) });
          }
        }
        return out;
      },
      // 全窓を利用可能領域全面 (margin差し引き) に重ねる。
      fullscreen(windows, output, opts = {}) {
        const m = opts.margin ?? 0;
        const r = Misty.layout._region(output);
        return (windows || []).map((w) =>
          Misty.layout._p(w, r.x + m, r.y + m, r.w - 2 * m, r.h - 2 * m),
        );
      },
      // 縦に等分。
      rows(windows, output, opts = {}) {
        const m = opts.margin ?? 0;
        const gap = opts.gap ?? 0;
        const r = Misty.layout._region(output);
        const n = Math.max(1, (windows || []).length);
        const h = (r.h - 2 * m - gap * (n - 1)) / n;
        return (windows || []).map((w, i) =>
          Misty.layout._p(w, r.x + m, r.y + m + i * (h + gap), r.w - 2 * m, h),
        );
      },
      // 横に等分。
      columns(windows, output, opts = {}) {
        const m = opts.margin ?? 0;
        const gap = opts.gap ?? 0;
        const r = Misty.layout._region(output);
        const n = Math.max(1, (windows || []).length);
        const cw = (r.w - 2 * m - gap * (n - 1)) / n;
        return (windows || []).map((w, i) =>
          Misty.layout._p(w, r.x + m + i * (cw + gap), r.y + m, cw, r.h - 2 * m),
        );
      },
      // グリッド (既定 cols = ceil(sqrt(n)))。
      grid(windows, output, opts = {}) {
        const m = opts.margin ?? 0;
        const gap = opts.gap ?? 0;
        const list = windows || [];
        const cols = Math.max(
          1,
          Math.min(opts.cols ?? Math.ceil(Math.sqrt(list.length || 1)), list.length || 1),
        );
        const rows = Math.ceil((list.length || 1) / cols);
        const r = Misty.layout._region(output);
        const cw = (r.w - 2 * m - gap * (cols - 1)) / cols;
        const ch = (r.h - 2 * m - gap * (rows - 1)) / rows;
        return list.map((w, i) =>
          Misty.layout._p(
            w,
            r.x + m + (i % cols) * (cw + gap),
            r.y + m + Math.floor(i / cols) * (ch + gap),
            cw,
            ch,
          ),
        );
      },
      // 左にマスター (ratio)、右に残りを縦積み。
      masterStack(windows, output, opts = {}) {
        const m = opts.margin ?? 0;
        const gap = opts.gap ?? 0;
        const list = windows || [];
        if (list.length === 0) return [];
        const ratio = Math.min(0.9, Math.max(0.1, opts.ratio ?? 0.6));
        const r = Misty.layout._region(output);
        const mw = (r.w - 2 * m - gap) * ratio;
        const [first, ...rest] = list;
        const out = [Misty.layout._p(first, r.x + m, r.y + m, mw, r.h - 2 * m)];
        const n = Math.max(1, rest.length);
        const sh = (r.h - 2 * m - gap * (n - 1)) / n;
        rest.forEach((w, i) =>
          out.push(
            Misty.layout._p(
              w,
              r.x + m + mw + gap,
              r.y + m + i * (sh + gap),
              r.w - 2 * m - mw - gap,
              sh,
            ),
          ),
        );
        return out;
      },
    },
    // -- 3. アプリ --
    apps: {
      list() {
        return immediate(JSON.parse(ops.op_misty_apps()));
      },
      async search(query) {
        const q = String(query ?? "").trim().toLowerCase();
        const all = await globalThis.Misty.apps.list();
        if (!q) return all;
        return all.filter(
          (a) =>
            a.name.toLowerCase().includes(q) ||
            a.id.toLowerCase().includes(q) ||
            (a.exec || "").toLowerCase().includes(q),
        );
      },
      launch(id) {
        return immediate(ops.op_misty_launch(String(id)));
      },
      async categories() {
        const all = await globalThis.Misty.apps.list();
        return [...new Set(all.flatMap((a) => a.categories || []))].sort();
      },
    },
    // -- 17. テーマ (共有テーマ + 出力別テーマ + CSS custom property) --
    theme: {
      get() {
        return immediate(JSON.parse(ops.op_misty_theme()));
      },
      // 共有テーマを更新する。patch は差分 (未指定の項目は現状維持)。
      // 例: Misty.theme.set({ accent: "#ff8a3d", dark: false })
      set(patch) {
        return immediate(ops.op_misty_theme_set(JSON.stringify(patch ?? {})));
      },
      // 出力別テーマを更新する。global への相対差分なので、
      // global を変えても出力別の上書きは追従する。
      // 例: Misty.theme.setFor("HDMI-1", { accent: "#7af" })
      setFor(output, patch) {
        return immediate(
          ops.op_misty_theme_set_for(String(output ?? ""), JSON.stringify(patch ?? {})),
        );
      },
      on(type, cb) {
        if (typeof cb !== "function") throw new TypeError("callback must be a function");
        if (type === "changed") {
          // テーマ変更は compositor 側の `theme-changed` イベントで通知される。
          // `Misty.on("theme-changed", ...)` と同じ配線を共有する。
          return Misty.on("theme-changed", cb);
        }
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
        return immediate(JSON.parse(ops.op_misty_stats_cpu()));
      },
      memory() {
        return immediate(JSON.parse(ops.op_misty_stats_memory()));
      },
      battery() {
        return immediate(JSON.parse(ops.op_misty_stats_battery()));
      },
      network() {
        return immediate(JSON.parse(ops.op_misty_stats_network()));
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
  globalThis.__misty_dispatch = (events) => {
    for (const e of events) {
      const list = handlers[e.type] || [];
      for (const cb of list) {
        try {
          cb(e);
        } catch (err) {
          Misty.log("handler error: " + err);
        }
      }
    }
  };

  // timeline完了通知。Promiseの解決と `Misty.on("timeline-done")` の両方に対応する。
  function timelineDoneHandler(e) {
    const id = String((e && e.id) ?? "");
    const resolve = timelineWaiters.get(id);
    if (resolve) {
      timelineWaiters.delete(id);
      resolve(id);
    }
  }
  // 内部ハンドラは設定のユーザー物ではないため、リロード後も残す。
  // ここで登録しておくと、設定ファイル読取に失敗して reset が走らない場合も
  // timeline のPromise解決が失われない。
  handlers["timeline-done"] = [timelineDoneHandler];

  // Rust側から毎フレーム呼ばれる。登録済みの onFrame コールバックへ now(ms) を渡す。
  globalThis.__misty_frame = (now) => {
    for (const cb of [...frameHandlers]) {
      try {
        cb(now);
      } catch (err) {
        Misty.log("frame error: " + err);
      }
    }
  };

  // 設定リロード時に購読を作り直すためのリセット
  // (設定ファイル側のon()登録はこの後に再実行される)
  // フック関数 (`__misty_on_*`) も削除し、旧設定の残留を防ぐ
  // (未定義時はRust既定にフォールバックする)
  globalThis.__misty_reset_handlers = () => {
    // setInterval のループを確実に停止する (旧設定のタイマ残りを防ぐ)。
    for (const h of timers) h.cancelled = true;
    timers.clear();
    frameHandlers.clear();
    ops.op_misty_set_frame_active(0);
    for (const k of Object.keys(handlers)) delete handlers[k];
    for (const k of Object.keys(globalThis)) {
      if (k.startsWith("__misty_on_")) {
        try {
          delete globalThis[k];
        } catch (_) {
          globalThis[k] = undefined;
        }
      }
    }
    // 内部ハンドラは設定のユーザー物ではないため、リロード後も残す。
    handlers["timeline-done"] = [timelineDoneHandler];
  };

  // 汎用フック呼び出し (Rust→JS)。`__misty_on_<name>(...args)` があれば
  // 呼び、戻りを `op_misty_hook_result` で返す。未定義・例外時は何も返さない。
  globalThis.__misty_hook = (name, ...args) => {
    const fn = globalThis["__misty_on_" + name];
    if (typeof fn === "function") {
      try {
        const r = fn(...args);
        Deno.core.ops.op_misty_hook_result(name, JSON.stringify(r ?? null));
      } catch (err) {
        Misty.log(name + " hook error: " + err);
      }
    }
  };

  // Rust側からのレイアウト要求を受け、設定の__misty_on_layoutがあれば
  // 結果をop経由で返す。なければ何も返さない (Rustが内蔵グリッドにフォールバック)。
  // 第3引数は出力一覧 (マルチ出力足場。単一時は1件)。
  globalThis.__misty_request_layout = (windows, output, outputs) => {
    if (typeof globalThis.__misty_on_layout === "function") {
      try {
        const r = globalThis.__misty_on_layout(windows, output, outputs);
        Deno.core.ops.op_misty_layout_result(JSON.stringify(r ?? null));
      } catch (err) {
        Misty.log("layout error: " + err);
      }
    }
  };

  // Rust側からの個別トランジション問い合わせを受け、設定の
  // __misty_on_transition(kind, win)があれば結果をop経由で返す。
  // kindは "open" | "move"。返値は {duration,easing,fade,slide} (省略可)。
  // 未定義・null時はRustが全体設定を使う。
  globalThis.__misty_request_transition = (kind, win) => {
    if (typeof globalThis.__misty_on_transition === "function") {
      try {
        const r = globalThis.__misty_on_transition(kind, win);
        Deno.core.ops.op_misty_transition_result(JSON.stringify(r ?? null));
      } catch (err) {
        Misty.log("transition error: " + err);
      }
    }
  };

  globalThis.console = {
    log(...args) {
      Misty.log("info", args.map(String).join(" "));
    },
    error(...args) {
      Misty.log("error", args.map(String).join(" "));
    },
    warn(...args) {
      Misty.log("warn", args.map(String).join(" "));
    },
    debug(...args) {
      Misty.log("debug", args.map(String).join(" "));
    },
  };

  console.log("[misty:js] boot ok");
})();
