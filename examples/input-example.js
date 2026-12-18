// 生入力フック + ヒットテストの例。
// MISTY_CONFIG=examples/input-example.js cargo run
//
// - `Misty.setInputCapture({...})` で生イベントを購読する (既定OFF)。
// - `__misty_on_input(ev)` が `{handled:true}` を返すと、そのイベントは
//   クライアント・WM・キーバインドへ流れない。`{pass:true}` で通常処理。
// - `grabPointer` / `grabKeyboard` を true にすると、フックが `pass` を
//   返さない限り既定で消費する (モード/グラブの土台)。
// - `Misty.hitTest(x,y)` は直近レイアウトの最前面窓と名前付きMarkを返す。
(async () => {
  await Misty.setInputCapture({
    pointer: true,
    keyboard: true,
    axis: true,
    grabPointer: false,
    grabKeyboard: false,
  });

  globalThis.__misty_on_input = (ev) => {
    const hit = ev.hit
      ? ` window=${ev.hit.window ?? "-"} mark=${ev.hit.mark ?? "-"}`
      : "";
    if (ev.type === "pointer-motion") {
      Misty.log(`[input-example] pointer-motion x=${ev.x} y=${ev.y}${hit}`);
      return { pass: true };
    }
    if (ev.type === "pointer-button") {
      Misty.log(
        `[input-example] pointer-button b=${ev.button} pressed=${ev.pressed}${hit}`,
      );
      return { pass: true };
    }
    if (ev.type === "pointer-axis") {
      Misty.log(`[input-example] pointer-axis dx=${ev.dx} dy=${ev.dy}`);
      return { pass: true };
    }
    if (ev.type.startsWith("gesture-")) {
      Misty.log(
        `[input-example] ${ev.type} fingers=${ev.fingers ?? "-"} scale=${ev.scale ?? "-"}`,
      );
      return { pass: true };
    }
    if (ev.type === "key") {
      Misty.log(`[input-example] key code=${ev.code} pressed=${ev.pressed}`);
      // 例: 'a' はコンポジタ側で消費する
      if (ev.pressed && ev.code === 38) return { handled: true };
      return { pass: true };
    }
    return { pass: true };
  };

  Misty.log("[input-example] ready");
})();
