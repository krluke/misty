// 内蔵グリッドと同等の配置をJSで再現した例。
// NEXUS_CONFIG=samples/configs/grid.js cargo run
globalThis.__nexus_on_layout = (windows, output) => {
  const GAP = 8;
  const n = windows.length;
  if (n === 0) return [];
  const cols = Math.ceil(Math.sqrt(n));
  const rows = Math.max(1, Math.ceil(n / cols));
  const cellW = Math.max(100, Math.floor((output.w - GAP * (cols + 1)) / cols));
  const cellH = Math.max(100, Math.floor((output.h - GAP * (rows + 1)) / rows));
  return windows.map((w, i) => {
    const col = i % cols;
    const row = Math.floor(i / cols);
    return {
      id: w.id,
      x: GAP + col * (cellW + GAP),
      y: GAP + row * (cellH + GAP),
      w: cellW,
      h: cellH,
    };
  });
};

Nexus.on("window-opened", (e) => console.log(`[grid] opened id=${e.id}`));
