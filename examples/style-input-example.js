// per-window見た目 + 入力ポリシーの例。
// MISTY_CONFIG=examples/style-input-example.js cargo run
//
// - `__misty_on_style(win)` はレイアウト/フォーカス/タイトル変化時だけ呼ばれる。
//   返した effects は窓ごとにキャッシュされる (毎フレームJSは走らない)。
// - `Misty.setInputPolicy({...})` でクリック・ドラッグ・フォーカスの振る舞いを宣言する。
(async () => {
  globalThis.__misty_on_style = (win) => {
    Misty.log(`[style-example] id=${win.id} active=${win.active} app=${win.appId}`);
    if (win.active) {
      // 選択窓: 太い緑の縁・シャドウなし
      return { effects: { borderWidth: 4, borderColor: "#44ff99", shadows: false } };
    }
    // 非選択窓: 濃いディム・小さめの角丸・タイトルバー
    return {
      effects: { dimStrength: 0.4, radius: 4 },
      window: { titlebar: true },
    };
  };

  await Misty.setInputPolicy({
    clickToFocus: false,
    raiseOnClick: true,
    blurOnBackgroundClick: false,
    focusNewWindows: false,
    dragButton: "right",
    dragMods: ["logo"],
  });

  Misty.on("window-opened", (e) => Misty.log(`[style-example] opened id=${e.id}`));
  Misty.log("[style-input-example] ready");
})();
