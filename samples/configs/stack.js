// 全ウィンドウをフルスクリーンに積む例。
// NEXUS_CONFIG=samples/configs/stack.js cargo run
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};

Nexus.on("window-opened", (e) => console.log(`[stack] opened id=${e.id}`));
