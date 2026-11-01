// {{displayName}} — Nexus Compositor テンプレート。
//
//   NEXUS_TEMPLATE={{name}} cargo run
//
// 雛形の内容:
// - 中央にカードを1枚描く (HTMLオーバーレイ)
// - onFrame で時間に応じて色をアニメーション
// - キーバインド: Ctrl+Alt+Q で終了
//
// 何を作るか:
// - `__nexus_on_layout(windows, output)` で窓の配置を決める
// - `Nexus.setOverlay(html)` でUIを描く (内蔵HTMLサブセット)
// - `Nexus.configure({...})` で見た目 (グリッド/影/アニメ) を調整
// - `Nexus.setKeybinds([...])` でキー操作
// 詳細: docs/js-api.md / docs/templates.md

Nexus.configure({
  overlay: true,
  cursor: true,
  animations: { enabled: true, durationMs: 180 },
  effects: { shadows: true },
});

// 窓は出力いっぱいに重ねる (雛形。好きなレイアウトに変更する)。
globalThis.__nexus_on_layout = (windows, output) => {
  return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: output.w, h: output.h }));
};

// 中央カード。onFrame で背景色をゆっくり変化させる。
let phase = 0;
const card = () => {
  const o = Nexus.output();
  const side = Math.min(o.w, o.h) * 0.5;
  const r = Math.round(34 + 24 * Math.sin(phase));
  const g = Math.round(40 + 20 * Math.sin(phase + 2));
  const b = Math.round(70 + 40 * Math.sin(phase + 4));
  const bg = `rgb(${r},${g},${b})`;
  return (
    `<div style="display:flex;flex-direction:column;align-items:center;justify-content:center;width:100%;height:100%">` +
    `<div style="display:flex;flex-direction:column;align-items:center;justify-content:center;` +
    `width:${side}px;height:${side}px;background:${bg};border-radius:24px;gap:12px">` +
    `<div style="font-size:40px;color:#e8ecf8;font-weight:bold">{{displayName}}</div>` +
    `<div style="font-size:16px;color:#9aa3c0">Nexus Compositor template</div>` +
    `</div></div>`
  );
};

Nexus.setOverlay(card());

// 毎フレーム呼ばれる。色を更新して再描画する。
Nexus.onFrame(() => {
  phase += 0.02;
  Nexus.setOverlay(card());
});

Nexus.setKeybinds([
  { mods: ["ctrl", "alt"], code: 24, action: "quit" }, // Ctrl+Alt+Q
  { mods: ["super"], code: 24, action: "quit" },
]);
