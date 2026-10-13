// 宣言的キーバインドの例。
// NEXUS_CONFIG=samples/configs/keybinds-example.js cargo run
//
// - mods: logo/super/mod, ctrl/control, alt, shift (列挙分が全て押下で発火)
// - code: XKBキーコード。押下時の `hotkey candidate: code=N` ログで実測する
//   (参考: T=28, J=44, K=45, Q=24, Enter=36, R=27, Esc=9)
// - action: spawn:<cmd> / close / focus-next / focus-prev / reload / quit
// - 空配列でRust内蔵既定に戻る。不正エントリは警告して無視される
Nexus.setKeybinds([
  { mods: ["ctrl", "alt"], code: 28, action: "spawn:foot" },
  { mods: ["ctrl", "alt"], code: 36, action: "spawn:alacritty" },
  { mods: ["ctrl", "alt"], code: 24, action: "close" },
  { mods: ["ctrl", "alt"], code: 44, action: "focus-next" },
  { mods: ["ctrl", "alt"], code: 45, action: "focus-prev" },
  { mods: ["ctrl", "alt"], code: 27, action: "reload" },
]);
console.log("[keybinds-example] registered");
