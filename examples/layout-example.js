// Nexus.layout ヘルパのデモ (テンプレートではない機能サンプル)。
//
//   NEXUS_CONFIG=examples/layout-example.js cargo run
//
// 窓を横に等分し、Ctrl+Alt+T で foot を追加、Ctrl+Alt+Q で終了する。
// 数十行で「タイル型」の最小が書けることを示す。

Nexus.configure({ overlay: false, cursor: true });

globalThis.__nexus_on_layout = (wins, out) =>
  Nexus.layout.columns(wins, out, { gap: 8, margin: 8 });

Nexus.setKeybinds([
  { mods: ["ctrl", "alt"], code: 28, action: "spawn:foot", repeat: false }, // Ctrl+Alt+T
  { mods: ["ctrl", "alt"], code: 24, action: "quit", repeat: false }, // Ctrl+Alt+Q
]);

console.log("[layout-example] ready");
