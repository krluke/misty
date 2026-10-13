// カスケード (ずらし重ね) の例。
// NEXUS_CONFIG=samples/configs/cascade.js cargo run
globalThis.__nexus_on_layout = (windows, output) => {
  const STEP = 36;
  const W = 800;
  const H = 600;
  return windows.map((w, i) => ({
    id: w.id,
    x: Math.min(STEP * i, Math.max(0, output.w - W)),
    y: Math.min(STEP * i, Math.max(0, output.h - H)),
    w: Math.min(W, output.w),
    h: Math.min(H, output.h),
  }));
};

Nexus.on("window-opened", (e) => console.log(`[cascade] opened id=${e.id}`));
