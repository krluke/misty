// Nexus.ui のブラウザプレビュー。
// `templates/_shared/ui/ui.js` が生成するHTMLをそのまま表示する。
// (内蔵レンダラ向けなので、ブラウザでも概ね同じ見た目になる)
(function () {
  const ui = globalThis.Nexus.ui;
  const { col, row, text, button, panel, bar, menu, spacer, progress } = ui;

  const html = col(
    [
      bar({
        left: [text("⬢", { fontSize: 24 })],
        center: [text("Nexus.ui components", { color: ui.theme.text })],
        right: [text("12:34", { color: ui.theme.dim })],
      }),
      row(
        [
          panel(
            [
              text("Panel", { fontSize: ui.theme.fontLg }),
              text("再利用できる部品集", { color: ui.theme.dim }),
              progress(0.6),
              row([button("OK"), button("Cancel", { background: ui.theme.danger })]),
            ],
            { flexGrow: 2 },
          ),
          panel([menu(["Workspace 1", "Workspace 2", "New Workspace"], { selected: 1 })], {
            flexGrow: 1,
          }),
        ],
        { flexGrow: 1, alignItems: "stretch" },
      ),
    ],
    { width: "100%", height: "100%", gap: 12 },
  );

  document.getElementById("stage").innerHTML = html;
})();
