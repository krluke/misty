// 全ウィンドウをフルスクリーンに積む例。
// MISTY_CONFIG=examples/stack.js cargo run
globalThis.__misty_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};

Misty.on("window-opened", (e) => console.log(`[stack] opened id=${e.id}`));
