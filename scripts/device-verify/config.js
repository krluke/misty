// 実機計測/目視確認 総合 config (E-1a / E-1b / E-2 / E-4)
//
// 使い方:
//   1) compositor をこの config で起動する
//        MISTY_CONFIG=scripts/device-verify/config.js \
//          bash scripts/run-misty-release.sh scripts/device-verify/config.js
//   2) 必要なモードへ切り替える:
//        __v.mode("clear")     透明 overlay (装飾の視認用, 既定)
//        __v.mode("zorder")    overlay probe (overlay > layer の z-order)
//        __v.mode("images")    画像/SVG アセット (E-2)
//        __v.mode("timeline")  #card (E-4)
//   3) 補助:
//        __v.margin(24)        画面端の余白margin (gap 96 固定)
//        __v.gap(96)           窓どうしの間隔 (装飾 2*32=64 < 96 で重ならない)
//        __v.edge(true)        窓を画面端まで詰める (layer が窓より前面の確認)
//        __v.edge(false)       元の余白へ戻す
//        __v.layers("off")     layer を全部外す
//        __v.layers("on")      layer を戻す
//        __v.decoInput(false)  装飾の input を off にする (E-1b #5)
//        __v.decoInput(true)   装飾の input を on にする
//        __v.decoColor("#f0f") 装飾 frame の色を手動で差し替える (E-1b #11)
//
// 役割が明示されていること (ユーザー報告で「意味不明」とされた要素):
//   - BAR       = 出力に固定した全出力共通の帯 (global status layer)
//   - 水色四角   = app icon の placeholder (実際のアイコンを後で差す位置)
//   - BAR BTN   = アクセント色 (水色/緑) を切り替える (押した結果が画面に出る)
//   - 右端テキスト = 装飾 BTN のクリック数 (E-1b の入力到達確認)
//   - VEIL      = 出力左端の縦レール。input:false なのでクリックは下の窓へ素通し
//   - DOCK      = HDMI 専用の下端帯 (per-output layer)
//
// .layout の margin / gap と装飾 (inset 32) の関係:
//   - 実際の「画面端から窓まで」は `margin + gap`。
//     BAR / VEIL (各 40px) の上に ring を出さないには
//     `margin + gap >= 72` (= inset 32 + 40) が必要。
//   - 2窓の装飾が重ならないには `gap >= inset*2 = 64`。
//     gap 96 なら ring の外側同士に 32px の余白が残る。
//
// 出力名はハードコードせず `Misty.outputs()` から解決する。実機の
// connector 名は環境によって変わるため。
(async () => {
  const outputs = Misty.outputs() || [];
  // 1番目 = 主出力 (eDP)、2番目 = 外付け (HDMI)。
  const OUT_EDP = outputs[0]?.name || "misty-drm-EmbeddedDisplayPort-1";
  const OUT_HDMI = outputs[1]?.name || OUT_EDP;

  const transparent =
    `<style>html,body{margin:0;width:100%;height:100%;background:transparent}</style>`;

  const overlays = {
    // 装飾 ring と窓を遮らない (E-1b の既定)
    clear: transparent,
    // overlay が layer より前面か (上端の bar に重ねる)
    zorder: `<style>html,body{margin:0;width:100%;height:100%;background:transparent}
      .probe{position:absolute;background:#ff2d55;color:#fff;font:13px sans-serif;
             display:flex;align-items:center;justify-content:center}
      .tl{left:0;top:0;width:140px;height:40px}
      .bl{right:0;bottom:0;width:140px;height:48px}
      </style>
      <div class="probe tl">OVERLAY</div><div class="probe bl">OVERLAY</div>`,
    // E-2: 画像/SVG アセット
    images: `<style>html,body{margin:0;width:100%;height:100%;background:transparent}
      .panel{position:absolute;left:24px;top:96px;padding:14px 16px;background:#0d1620;
             color:#fff;font:15px sans-serif;border:1px solid #2b3a4a}
      .row{display:flex;gap:14px;align-items:center;margin-bottom:10px}
      .bg{width:64px;height:64px;background-image:url(/ui/pixel_16x16.png);
          background-repeat:no-repeat;border:1px dashed #456}
      .broken{width:32px;height:32px;border:1px dashed #a44}
      </style>
      <div class="panel">
        <div class="row"><img src="/ui/pixel_16x16.png" style="width:64px;height:64px">
          <span>absolute /ui/ PNG</span></div>
        <div class="row"><img src="pixel_16x16.png" style="width:64px;height:64px">
          <span>relative PNG</span></div>
        <div class="row"><img src="/ui/logo.svg" style="width:120px;height:40px">
          <span>absolute /ui/ SVG</span></div>
        <div class="row"><div class="bg"></div><span>background-image</span></div>
        <div class="row"><div class="broken"></div><span>broken (描画されない)</span></div>
      </div>`,
    // E-4: timeline の対象
    timeline: `<style>html,body{margin:0;width:100%;height:100%;background:transparent}
      #card{position:absolute;left:24px;top:140px;width:240px;height:120px;
            background:#2e7d32;color:#fff;font:20px sans-serif;padding:8px;box-sizing:border-box}
      </style><div id="card">TIMELINE CARD</div>`,
  };

  // --- 状態 ---
  let overlayMode = "clear";
  let layersOn = true;
  let decoInput = true;
  let decoColor = null; // null のときは active/hovered で色を決める

  const layerDefs = () => [
    [
      // VEIL: 出力左端の縦レール。input:false なのでクリックは下の窓へ
      // 素通しされる (layer の入力制御の確認用)。
      "veil",
      {
        html: `<style>html,body{margin:0;height:100%;background:#241d3a;color:#d8cdf2;
          font:11px sans-serif;display:flex;align-items:center;justify-content:center;
          text-align:center;box-sizing:border-box;border-right:1px solid #3d3159}
          .t{font-weight:700;letter-spacing:1px}
          .c{font-size:9px;color:#9c8bc8;margin-top:4px}
          </style>
          <div><div class="t">VEIL</div><div class="c">input off</div></div>`,
        anchor: "left",
        size: 40,
        input: false,
        z: 0,
      },
    ],
    [
      "bar",
      {
        html: `<style>html,body{margin:0;height:100%;
          background:var(--misty-panel,#16202e);color:var(--misty-text,#eaf2fb);
          font:14px sans-serif}
          .in{display:flex;align-items:center;gap:10px;padding:0 14px;height:100%}
          .brand{font-weight:700;letter-spacing:.5px}
          .cap{font-size:11px;color:var(--misty-muted,#8fa3b8)}
          /* テーマのアクセントを可視化する chip (E-3)。 */
          #theme-chip{width:16px;height:16px;border-radius:4px;
                background:var(--misty-accent,#5b6cff)}
          #icon{width:22px;height:22px;border-radius:5px;background:#7af;
                box-shadow:0 0 0 1px rgba(255,255,255,.22)}
          #bar-btn{background:#23384f;color:#eaf2fb;border:1px solid #3c5877;
                   border-radius:6px;font:12px sans-serif;padding:4px 10px}
          #bar-btn:hover{background:#2d4a68}
          #deco-state{margin-left:auto;font:13px sans-serif;color:#9fe8c0}
          </style>
          <div class="in"><span id="theme-chip"></span>
          <span class="brand">MISTY BAR</span>
          <span class="cap">global status layer</span>
          <span id="icon" title="app icon placeholder"></span>
          <span class="cap">app icon</span>
          <button id="bar-btn" data-misty="bar-btn">BAR BTN: accent on</button>
          <span id="deco-state">deco clicks: 0</span></div>`,
        anchor: "top",
        size: 40,
        input: true,
        // BAR は VEIL より前面 (上端帯は BAR だけを見せ、VEIL は下端に回す)
        z: 10,
      },
    ],
  ];

  const dockDef = {
    html: `<style>html,body{margin:0;height:100%;background:#10312b;color:#dff5ec;
      font:14px sans-serif;padding:0 14px;display:flex;align-items:center;gap:10px}
      .cap{font-size:11px;color:#7fb8a8}
      </style>
      <span>DOCK</span><span class="cap">HDMI only</span>`,
    anchor: "bottom",
    size: 48,
    input: true,
    z: 5,
  };

  const applyLayers = () => {
    if (!layersOn) {
      Misty.setLayer("bar", null);
      Misty.setLayer("veil", null);
      Misty.setLayerFor(OUT_HDMI, "dock", null);
      return;
    }
    for (const [id, spec] of layerDefs()) Misty.setLayer(id, spec);
    Misty.setLayerFor(OUT_HDMI, "dock", dockDef);
  };

  const applyOverlay = () => {
    Misty.setOverlay(overlays[overlayMode] || transparent);
  };

  globalThis.__v = {
    // 出力名 (計測スクリプトが参照する)。
    outputs() {
      return { edp: OUT_EDP, hdmi: OUT_HDMI };
    },
    mode(name) {
      overlayMode = overlays[name] ? name : "clear";
      applyOverlay();
      console.log("[verify] overlay mode =", overlayMode);
      return overlayMode;
    },
    // 画面端からの余白margin。gap は 96 (装飾 2*32=64 < 96) に固定。
    // 実際の「画面端から窓まで」は margin + gap。
    margin(px) {
      const m = Math.max(0, Math.min(512, Number(px) || 0));
      Misty.configure({ layout: { margin: m, gap: 96, preset: "columns" } });
      console.log("[verify] layout margin =", m, "gap = 96");
      return m;
    },
    // 窓どうしの間隔。margin は 24 に固定。
    gap(px) {
      const g = Math.max(0, Math.min(512, Number(px) || 0));
      Misty.configure({ layout: { margin: 24, gap: g, preset: "columns" } });
      console.log("[verify] layout margin = 24 gap =", g);
      return g;
    },
    // 窓を画面端まで詰める (layer が窓より前面であることの確認用)。
    edge(on) {
      const v = on === undefined ? true : !!on;
      const m = v ? 0 : 24;
      const g = v ? 0 : 96;
      Misty.configure({ layout: { margin: m, gap: g, preset: "columns" } });
      console.log("[verify] layout edge =", v, "margin =", m, "gap =", g);
      return v;
    },
    layers(on) {
      layersOn = on === undefined ? true : !!on;
      applyLayers();
      console.log("[verify] layers =", layersOn);
      return layersOn;
    },
    decoInput(on) {
      decoInput = on === undefined ? true : !!on;
      Misty.relayout();
      console.log("[verify] decoration input =", decoInput);
      return decoInput;
    },
    decoColor(css) {
      decoColor = css || null;
      Misty.relayout();
      console.log("[verify] decoration color override =", decoColor);
      return decoColor;
    },
    // 装飾 scene の DOM を差し替える (E-1b #7) のヘルパー
    async setDecoText(winId, selector, text) {
      return await Misty.dom.request({
        op: "setText",
        selector,
        text,
        decoration: winId,
      });
    },
  };

  // --- 装飾 scene (E-1b) ---
  //
  // 装飾 viewport は「窓 + inset*2」= 窓の上下左右 32px 外側。
  // ring (border 8px) を inset 24px に置くと ring の内側がちょうど
  // 窓の縁に接する (窓との間に隙間が出ない)。
  globalThis.__misty_on_decoration = (win) => {
    let color = "#3a5a8a"; // 非アクティブ
    if (win.hovered) color = "#4ad07a"; // hover 中
    if (win.active) color = "#ff8a3d"; // アクティブ
    if (decoColor) color = decoColor;
    return {
      html: `<style>
        html,body{margin:0;background:transparent}
        .frame{position:absolute;inset:24px;border:8px solid ${color};border-radius:14px}
        .tag{position:absolute;left:16px;top:6px;color:${color};font:12px sans-serif;
             line-height:16px}
        .btn{position:absolute;right:8px;top:4px;width:48px;height:18px;
             background:${color};color:#000;font:11px sans-serif;border-radius:4px}
        #fade{position:absolute;left:16px;bottom:6px;height:16px;line-height:16px;
              padding:0 6px;background:${color};color:#000;font:10px sans-serif;
              border-radius:3px}
        </style>
        <div class="frame"></div>
        <div class="tag" id="tag">${win.title || "window"}</div>
        <button class="btn" id="deco-btn" data-misty="deco-btn">BTN</button>
        <div id="fade">inset 32</div>`,
      inset: 32,
      input: decoInput,
    };
  };

  // --- scene 要素イベント (装飾のボタン等) ---
  globalThis.__decoClicks = 0;
  globalThis.__barAccent = true;
  globalThis.__misty_on_element = (ev) => {
    if (ev.id === "deco-btn" && ev.kind === "click") {
      globalThis.__decoClicks += 1;
      // bar layer のラベルへ反映 (画面上で確認できるようにする)
      Misty.dom.request({
        op: "setText",
        selector: "#deco-state",
        text: `deco clicks: ${globalThis.__decoClicks}`,
        layer: "bar",
      });
      return { handled: true }; // client へは流さない
    }
    if (ev.id === "bar-btn" && ev.kind === "click") {
      // BAR BTN の役割: バーのアクセント色 (水色/緑) を切り替える。
      // 押した結果が画面に出ることを確認できるようにする。
      globalThis.__barAccent = !globalThis.__barAccent;
      const on = globalThis.__barAccent;
      Misty.dom.request({
        op: "setStyle",
        selector: "#icon",
        prop: "background",
        value: on ? "#7af" : "#7afc86",
        layer: "bar",
      });
      Misty.dom.request({
        op: "setText",
        selector: "#bar-btn",
        text: on ? "BAR BTN: accent on" : "BAR BTN: accent off",
        layer: "bar",
      });
      return { handled: true };
    }
    return null;
  };

  // --- 初期適用 ---
  globalThis.__v.margin(24);
  applyLayers();
  applyOverlay();
})();
