// 標準構成 (最小タイリング + 外部ランチャー)。
// `cargo run` 素の起動、または NEXUS_CONFIG=samples/configs/standard.js で使う。
//
// 方針:
// - Compositorは「窓をタイル配置し、キーを流す」だけ。ランチャー/バー/通知は
//   外部クライアントに委譲する (ここではランチャーのみ。バーは搭載しない)。
// - 実機想定で Super (logo) 運用。ネストで試すときは mods を ["ctrl","alt"] に
//   置き換える (または以下の MOD を変更する)。
// - 内蔵オーバーレイや専用UIは持たない (改造は各自のクライアント設定で行う)。
//
// キー (XKBコードは evdev+8):
//   Super+Enter=端末 (foot) / Super+D=ランチャー (wofi drun) / Super+Q=閉じる
//   Super+H/J/K/L=フォーカス移動 / Super+Shift+Q=終了 / Super+R=設定リロード
//   コード: Return=36 D=40 Q=24 H=43 J=44 K=45 L=46 R=27

(async () => {
  const GAP = 8;
  // ランチャー。wofi が無ければ fuzzel 等へ変更する。
  const LAUNCHER = "wofi --show drun";

  // 窓の並び (タイル配置順)。開いた順を維持する。
  let order = [];

  const arrange = (windows) => {
    const ids = windows.map((w) => w.id);
    order = order.filter((id) => ids.includes(id));
    for (const id of ids) if (!order.includes(id)) order.push(id);
  };

  // 単純グリッド自動配置。n 個の窓を正方形に近い格子へ敷き詰める。
  globalThis.__nexus_on_layout = (windows, output) => {
    arrange(windows);
    const n = order.length;
    if (n === 0) return [];
    const cols = Math.ceil(Math.sqrt(n));
    const rows = Math.ceil(n / cols);
    const cw = Math.floor((output.w - GAP * (cols + 1)) / cols);
    const ch = Math.floor((output.h - GAP * (rows + 1)) / rows);
    return windows.map((w) => {
      const i = order.indexOf(w.id);
      const col = i % cols;
      const row = Math.floor(i / cols);
      return {
        id: w.id,
        x: GAP + col * (cw + GAP),
        y: GAP + row * (ch + GAP),
        w: Math.max(50, cw),
        h: Math.max(50, ch),
      };
    });
  };

  // 出現は即時、移動は軽くアニメーション。
  globalThis.__nexus_on_transition = (kind) => {
    if (kind === "open") return { duration: 0, fade: false, slide: false };
    return {};
  };

  // 余白はレイアウト側 (GAP) で確保するため、Rust側の窓余白は0にする。
  await Nexus.configure({
    window: { margin: 0, titlebar: false },
    animations: { duration: 160, easing: "cubic-out", fade: false, slide: true },
  });

  // ネスト検証時は mods を ["ctrl","alt"] にする。
  await Nexus.setKeybinds([
    { mods: ["logo"], code: 36, action: "spawn:foot" },
    { mods: ["logo"], code: 40, action: `spawn:${LAUNCHER}` },
    { mods: ["logo"], code: 24, action: "close" },
    { mods: ["logo"], code: 43, action: "focus-prev" },
    { mods: ["logo"], code: 46, action: "focus-next" },
    { mods: ["logo"], code: 44, action: "focus-next" },
    { mods: ["logo"], code: 45, action: "focus-prev" },
    { mods: ["logo"], code: 27, action: "reload" },
    { mods: ["logo", "shift"], code: 24, action: "quit" },
  ]);

  Nexus.on("window-opened", () => Nexus.relayout());
  Nexus.on("window-closed", () => Nexus.relayout());
  console.log("[standard] ready");
})();
