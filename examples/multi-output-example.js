// マルチ出力の最小例 (機能サンプル)。
//
//   NEXUS_CONFIG=examples/multi-output-example.js cargo run
//
// - 出力ごとに専用オーバーレイ (DISPLAY n) を表示 (Nexus.setOverlayFor)。
// - 窓を出力へ順に割り当てて配置 (placement の "output")。

(async () => {
  const outs = await Nexus.outputs();
  for (const [i, o] of outs.entries()) {
    Nexus.setOverlayFor(
      o.name,
      `<div style="display:flex;width:${o.w}px;height:${o.h}px;align-items:center;` +
        `justify-content:center;color:#9fe6a0;font-size:48px;letter-spacing:2px">` +
        `DISPLAY ${i + 1} · ${o.name}</div>`,
    );
  }

  globalThis.__nexus_on_layout = (windows, output, outputs) => {
    const list = outputs && outputs.length ? outputs : output ? [output] : [];
    return windows.map((w, i) => {
      const o = list[i % Math.max(1, list.length)] || output;
      return {
        id: w.id,
        output: o ? o.name : "",
        x: 8,
        y: 8,
        w: Math.max(1, (o ? o.w : w.w) - 16),
        h: Math.max(1, (o ? o.h : w.h) - 16),
      };
    });
  };

  console.log("[multi-output-example] ready");
})();
