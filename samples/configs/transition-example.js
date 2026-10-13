// 個別トランジション指定の例。
// NEXUS_CONFIG=samples/configs/transition-example.js cargo run
//
// 全体設定 (configure) を土台に、窓・種別ごとの上書きを
// __nexus_on_transition(kind, win) で返す。省略・nullは全体設定に
// フォールバックする。例外時はログのみで全体設定が使われる。
(async () => {
  await Nexus.configure({
    animations: { duration: 220, easing: "cubic-out", fade: true, slide: true },
  });

  globalThis.__nexus_on_transition = (kind, win) => {
    // 新規はゆっくりフェードイン
    if (kind === "open") return { duration: 350, fade: true, slide: true };
    // ターミナル系の移動は速くフェードなし (ちらつき防止)
    const app = `${win.appId || ""} ${win.title || ""}`;
    if (/foot|alacritty|terminal/i.test(app)) return { duration: 120, fade: false };
    return null;
  };

  // ついでに除外・重ね順の例: 非アクティブを隠さず、zでactiveを最前面に
  globalThis.__nexus_on_layout = (windows, output) => {
    const gap = 8;
    const n = windows.length;
    if (n === 0) return [];
    const cols = Math.ceil(Math.sqrt(n));
    const cw = Math.max(100, Math.floor((output.w - gap * (cols + 1)) / cols));
    const rows = Math.ceil(n / cols);
    const ch = Math.max(100, Math.floor((output.h - gap * (rows + 1)) / rows));
    return windows.map((w, i) => ({
      id: w.id,
      x: gap + (i % cols) * (cw + gap),
      y: gap + Math.floor(i / cols) * (ch + gap),
      w: cw,
      h: ch,
      z: w.active ? 1 : 0,
    }));
  };
})();
