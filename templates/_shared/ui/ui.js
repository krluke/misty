// Nexus.ui — テンプレート共通のUI部品 (HTML文字列を生成する)。
//
// テンプレート配布物側のアセット。compositor コアには同梱されないため、
// 使うテンプレートの設定JSや HTML が明示的に読み込む (ブラウザプレビューでは
// mock-nexus.js の後で読み込む)。返すHTMLは内蔵レンダラのサブセット
// (div/span/p/button, flex/block, 限定的CSS) に収まる範囲で組み立てる。
//
// 使い方:
//   const { col, text, button, panel, bar, menu } = Nexus.ui;
//   Nexus.setOverlay(col([ text("Hello"), button("OK") ]));
// スタイルはオブジェクトで上書きできる (camelCase, 数値はpxになる):
//   button("OK", { background: "#2e7d32", borderRadius: 8 });
(function () {
  const Nexus = globalThis.Nexus;
  if (!Nexus || Nexus.ui) return;

  const theme = {
    bg: "#0b1020",
    panel: "#151b2e",
    panelAlt: "#1f2740",
    text: "#e8ecf8",
    dim: "#9aa3c0",
    accent: "#4a5fb0",
    accentText: "#ffffff",
    danger: "#b0413a",
    radius: 12,
    gap: 8,
    pad: 12,
    fontSm: 14,
    fontMd: 18,
    fontLg: 28,
  };

  const PX = new Set([
    "borderRadius",
    "padding",
    "margin",
    "gap",
    "fontSize",
    "width",
    "height",
    "top",
    "left",
  ]);

  function kebab(k) {
    return k.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
  }

  // JSオブジェクト → インラインstyle文字列。
  function style(obj) {
    const parts = [];
    for (const k in obj || {}) {
      const v = obj[k];
      if (v === undefined || v === null || v === false) continue;
      const val = typeof v === "number" && PX.has(k) ? v + "px" : v;
      parts.push(kebab(k) + ":" + val);
    }
    return parts.join(";");
  }

  function esc(s) {
    return String(s).replace(
      /[&<>"]/g,
      (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c],
    );
  }

  function box(tag, styleObj, inner) {
    return "<" + tag + ' style="' + style(styleObj) + '">' + (inner || "") + "</" + tag + ">";
  }

  function join(children) {
    return Array.isArray(children) ? children.join("") : children == null ? "" : String(children);
  }

  function merge(a, b) {
    return Object.assign({}, a, b || {});
  }

  function col(children, opts) {
    return box(
      "div",
      merge({ display: "flex", flexDirection: "column", gap: theme.gap }, opts),
      join(children),
    );
  }

  function row(children, opts) {
    return box(
      "div",
      merge({ display: "flex", flexDirection: "row", alignItems: "center", gap: theme.gap }, opts),
      join(children),
    );
  }

  function text(s, opts) {
    return box("span", merge({ color: theme.text, fontSize: theme.fontMd }, opts), esc(s));
  }

  function button(label, opts) {
    return box(
      "button",
      merge(
        {
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          gap: 6,
          color: theme.accentText,
          background: theme.accent,
          borderRadius: theme.radius,
          padding: 10,
          fontSize: theme.fontMd,
        },
        opts,
      ),
      esc(label),
    );
  }

  function panel(children, opts) {
    return box(
      "div",
      merge(
        {
          display: "flex",
          flexDirection: "column",
          gap: theme.gap,
          background: theme.panel,
          borderRadius: theme.radius,
          padding: theme.pad,
        },
        opts,
      ),
      join(children),
    );
  }

  function spacer(opts) {
    return box("div", merge({ flexGrow: 1 }, opts), "");
  }

  // 3分割バー。sections = { left, center, right } (各 HTML文字列 or 配列)。
  function bar(sections, opts) {
    const s = sections || {};
    const side = (xs) =>
      box("div", { display: "flex", flexDirection: "row", alignItems: "center", gap: theme.gap }, join(xs));
    const inner =
      side(s.left) +
      box(
        "div",
        {
          display: "flex",
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
          flexGrow: 1,
          gap: theme.gap,
        },
        join(s.center),
      ) +
      side(s.right);
    return box(
      "div",
      merge(
        {
          display: "flex",
          flexDirection: "row",
          alignItems: "center",
          width: "100%",
          height: 44,
          background: theme.panel,
          padding: 8,
          gap: theme.gap,
        },
        opts,
      ),
      inner,
    );
  }

  // 縦メニュー。items は文字列 or { label } / { label, value }。
  function menu(items, opts) {
    const o = merge({ selected: 0 }, opts);
    const rows = (items || []).map((it, i) => {
      const label = typeof it === "string" ? it : (it.label ?? String(it));
      const sel = i === o.selected;
      return box(
        "div",
        {
          display: "flex",
          flexDirection: "row",
          alignItems: "center",
          gap: 10,
          padding: 10,
          borderRadius: theme.radius,
          background: sel ? theme.accent : theme.panelAlt,
          color: sel ? theme.accentText : theme.text,
          fontSize: theme.fontMd,
        },
        (sel ? "▶ " : "  ") + esc(label),
      );
    });
    return col(rows, o.rowOpts || {});
  }

  function progress(value, opts) {
    const o = merge({ width: 200, height: 10 }, opts);
    const v = Math.max(0, Math.min(1, Number(value) || 0));
    const fill = box(
      "div",
      {
        width: Math.round(o.width * v),
        height: o.height,
        background: o.color || theme.accent,
        borderRadius: o.height / 2,
      },
      "",
    );
    return box(
      "div",
      {
        display: "flex",
        flexDirection: "row",
        width: o.width,
        height: o.height,
        background: theme.panelAlt,
        borderRadius: o.height / 2,
      },
      fill,
    );
  }

  // 購読式の最小状態ストア (リアクティブ風)。差分検出はしない粗粒度。
  function store(initial) {
    let state = { ...(initial || {}) };
    const subs = new Set();
    return {
      get: () => ({ ...state }),
      set(partial) {
        const next =
          typeof partial === "function" ? partial({ ...state }) : partial;
        state = { ...state, ...(next || {}) };
        for (const fn of subs) {
          try {
            fn(state);
          } catch (err) {
            console.error("[Nexus.ui.store] subscriber error:", err);
          }
        }
        return state;
      },
      subscribe(fn) {
        subs.add(fn);
        return () => subs.delete(fn);
      },
    };
  }

  // store を購読して render(state) の結果を overlay に流す。
  // 変更は概ね即座に反映される (過剰描画を避けたい場合はデバウンスを検討)。
  function mount(st, render) {
    const draw = (s) => Nexus.setOverlay(render(s));
    draw(st.get());
    return st.subscribe(draw);
  }

  Nexus.ui = {
    theme,
    style,
    escape: esc,
    col,
    row,
    text,
    button,
    panel,
    bar,
    menu,
    spacer,
    progress,
    store,
    mount,
  };
})();
