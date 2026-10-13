// エフェクト・デザインの例。
// NEXUS_CONFIG=samples/configs/effects-example.js cargo run
//
// シャドウ (色・濃さ・広がり・オフセット) と選択窓の縁 (幅・色) を
// HTML/CSS/JS側=この設定ファイルから自由にデザインできる。
// 不正値 (色名など) は無視して現状維持になる。
(async () => {
  // 大きめの青シャドウ + 赤い太縁 + 薄めのディム
  await Nexus.configure({
    effects: {
      shadows: true,
      shadowColor: "#1a2aff",
      shadowOpacity: 0.7,
      shadowBlur: 32,
      shadowOffsetX: 0,
      shadowOffsetY: 8,
      dim: true,
      dimStrength: 0.12,
      radius: 14,
      borderWidth: 3,
      borderColor: "#ff5555",
    },
    animations: { duration: 250, easing: "cubic-out" },
  });

  // シャドウなし・縁のみのミニマル例 (試すときは上のconfigureと置換):
  // await Nexus.configure({ effects: { shadows: false, borderWidth: 2, borderColor: "#5b6cff" } });

  Nexus.on("window-opened", (e) => console.log(`[effects] opened id=${e.id}`));
})();
