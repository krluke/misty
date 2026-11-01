// {{displayName}} — Nexus Compositor テンプレート。
//
//   NEXUS_TEMPLATE={{name}} cargo run
//
// 分担:
// - 見た目 (UI) は `ui/index.html` (+ `ui/*.css`)。Blitz が本物のHTML/CSSで描画。
// - 挙動はこのファイル (配置・キー・`Nexus.*`)。
//
// 何を作るか:
// - `__nexus_on_layout(windows, output)` で窓の配置を決める
// - `Nexus.configure({...})` で見た目/グリッド/影を調整
// - `Nexus.setKeybinds([...])` でキー操作
// - `Nexus.setOverlay(html)` でUIを差し替え/上書き (任意)
// 詳細: docs/js-api.md / docs/html-css.md / docs/templates.md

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

Nexus.setKeybinds([
  { mods: ["ctrl", "alt"], code: 24, action: "quit" }, // Ctrl+Alt+Q
  { mods: ["super"], code: 24, action: "quit" },
  { mods: ["ctrl", "alt"], code: 36, action: "spawn:foot" }, // Ctrl+Alt+Enter
]);
