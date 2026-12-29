// 個別トランジション指定の例。
// MISTY_CONFIG=examples/transition-example.js cargo run
//
// 全体設定 (configure) を土台に、窓・種別ごとの上書きを
// __misty_on_transition(kind, win) で返す。省略・nullは全体設定に
// フォールバックする。例外時はログのみで全体設定が使われる。
(async () => {
  await Misty.configure({
    animations: { duration: 220, easing: "cubic-out", fade: true, slide: true },
  });

  globalThis.__misty_on_transition = (kind, win) => {
    // 新規はゆっくりフェードイン。開始矩形と遅延configureも指定できる。
    if (kind === "open") {
      return {
        duration: 350,
        easing: "cubic-bezier(0.22,0.8,0.26,1)",
        fade: true,
        slide: true,
        from: { x: 0, y: 0, w: 640, h: 360 },
        resize: "defer",
      };
    }
    if (kind === "close") return { duration: 180, fade: true };
    // ターミナル系の移動は速くフェードなし (ちらつき防止)
    const app = `${win.appId || ""} ${win.title || ""}`;
    if (/foot|alacritty|terminal/i.test(app)) return { duration: 120, fade: false };
    return null;
  };

  // ついでに除外・重ね順の例: 非アクティブを隠さず、zでactiveを最前面に
  globalThis.__misty_on_layout = (windows, output) => {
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
