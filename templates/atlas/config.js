// Atlas: タイル・ワークスペース (メニュー制)。
// NEXUS_TEMPLATE=atlas cargo run   (または既定テンプレート)
//
// 考え方 (ゲームのメニュー画面方式):
// - 起動直後はセンタータイル=メニュー画面。アプリ起動はできない。
//   できるのはWorkspace (作業空間) の作成・選択のみ
// - メニューで行を選んでワークスペースに入ると、Niri的な
//   グリッド内自由配置の体験が始まる
// - グリッド寸法は画面アスペクト比に従う (COLSxROWS、セルは正方形に近い)
// - Mキー (Ctrl+Alt+M) でメニュー⇔作業空間を往復する
// - タイル (作業空間のみ): Enter=端末タイルを追加 (foot) / Q=削除 / ←→↑↓=フォーカス移動 /
//   \=長辺分割 / [=縦合成 ]=横合成 (フォーカス側が残り相手端末は閉じる) /
//   -+ または Ctrl+Alt+スクロールでズーム。
//   WS入場直後は非表示。全体表示 (Ctrl+Alt+O) 中はEnter無効。
//   ズーム段は 1→2→3→4→8 セル。ズームでタイルは表示領域に追従
//   (2x2表示の縦長1x2→単一セルで1x1→縮小で1x2へ復帰)
//   ズームのたびフォーカスタイルを画面中央に表示する。
//   ←→↑↓ は無限キャンバス航行: 可視領域内をフォーカス移動し、フォーカスタイルが
//   押下方向の可視端に接していると、フォーカスは据え置きでビューポートを
//   (可視セル数−1) だけ押下方向へシフトする。画面外にタイルがあっても端はパン優先。
//   1x1表示・全体表示は通常移動 (カメラはフォーカスへ追従)。
//   画面外へ出る/から入るタイルもMarksに残し、カメラ移動のアフィン補間で滑らかに
//   スライドさせる (可視部分への即時クリップはしない)。
//   拡大縮小は animations.zoom で時間・easing を設定できる。
//   Qはタイルが無ければ従来どおり最前面の窓を閉じる
//   標準ではタイルは端末そのもの (基盤・方眼・アニメは無し)。端末が閉じればタイルも消える。
//   タイリング確認は NEXUS_TILES_ONLY=1 (全タイル追加が空タイル・方眼/演出あり)。
//   そのモードでは Ctrl+Alt+Shift+Enter で空タイルを1つ追加できる。
// - Ctrl+Alt+A: アプリランチャー (外部 wofi --show drun) を起動。
// - フロート窓 (ダイアログ等) はタイルに載せず、Rustのfloat矩形で表示する。
// - 全画面/最大化の窓は出力全体を専有する (タイル配置より優先)。
// - Ctrl+Alt+左ドラッグ: 窓を掴んで離した位置のセルへスナップ (window-drag-drop)
// - 窓はタイルの「中身」。窓を開くとフォーカスタイル(無ければ最寄り空き)へ割当て、
//   フォーカス移動・タイルクリックで窓フォーカスも追従する (Tiles↔Windows 統合)
// - 実機では NEXUS_SUPER=1 で Super 運用に切替 (既定はネスト用 Ctrl+Alt)。
//
// XKBコード (evdev+8)。T=28 A=38 Enter=36 Q=24 M=58 N=57 W=25
// h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35 \=51
// 矢印 ←=113 →=114 ↑=111 ↓=116
(async () => {
  // 正方グリッド (セルは画面アスペクト比と同形で画面にフィット)
  const COLS = 8;
  const ROWS = 8;
  // ズーム段 (可視セル数)。cam.z はこの添字で、0=グリッド全体 → ZMAX=単一セル。
  // 1→2→3→4→8 の順に段階的にズームする。
  const ZOOMS = [
    { c: 8, r: 8 },
    { c: 4, r: 4 },
    { c: 3, r: 3 },
    { c: 2, r: 2 },
    { c: 1, r: 1 },
  ];
  const ZMAX = ZOOMS.length - 1;
  // 窓の形。タイル基盤 (空きタイルの塗り・選択枠) も同じ余白・角丸で描き、
  // 実ウィンドウと見分けが付かないようにする (Rust側 window.margin と一致させる)
  const WIN_MARGIN = 8;
  const WIN_RADIUS = 12;
  // 標準: タイルを追加すると端末 (既定 foot) を起動してそのタイルに載せる。
  // タイリングだけを確認したいときは NEXUS_TILES_ONLY=1 で起動すると
  // 従来どおり空タイルのみになる。個別に空タイルを足すには Ctrl+Alt+Shift+Enter。
  const TILE_ONLY = Nexus.env("NEXUS_TILES_ONLY") === "1";
  const TILE_TERM = Nexus.env("NEXUS_TILE_TERM") || "foot";
  // 実機では NEXUS_SUPER=1 で Super 運用 (ネスト時は既定の Ctrl+Alt)。
  const SUPER = Nexus.env("NEXUS_SUPER") === "1";
  const MOD1 = SUPER ? ["logo"] : ["ctrl", "alt"];
  const MOD2 = SUPER ? ["logo", "shift"] : ["ctrl", "alt", "shift"];
  // ヒント表示用の修飾キー名 (実機=Super / ネスト=Ctrl+Alt)。
  const MODLABEL = SUPER ? "Super" : "Ctrl+Alt";
  // 視差効果を減らす設定 (NEXUS_REDUCE_MOTION=1) ならアニメを切る。
  const REDUCE = Nexus.reducedMotion();

  const gridRows = () => ROWS;

  const cam = { cx: 3, cy: 3, z: ZMAX };
  const spots = {}; // id -> {col,row,cs,rs,auto?} 窓の仮配置。タイルがあればタイルに従う
  // タイル: グリッド上の矩形 {col,row,cs,rs}。WSごとに保持する。
  // タイルはアプリを載せる枠で、WSを開いた直後は空 (何も表示しない)。
  const workspaces = [{ name: "home", cx: 3, cy: 3, z: ZMAX, tiles: [], sel: -1 }];
  let curWs = 0;
  let tiles = workspaces[0].tiles;
  let sel = -1;
  // mode: "menu" (センタータイル) | "ws" (作業空間)
  let mode = "menu";
  let menuSel = 0;
  const focusTile = { col: 0, row: 0 };
  // 閉じている途中の窓 (再割当されて一瞬別サイズで出るのを防ぐ)。
  const closing = new Set();
  // 分割で出来た空き区画へ載せる端末 (フォーカス/カメラは元の端末に留める)。
  let pendingFill = null;
  // 永続化のスロットル用 (連続するカメラ操作で書き込みすぎない)。
  let lastPersist = 0;

  // 永続化された WS/カメラを復元する (タイルは窓IDが変わるため復元しない)。
  {
    const saved = Nexus.loadState();
    if (saved && Array.isArray(saved.workspaces) && saved.workspaces.length) {
      workspaces.length = 0;
      for (const w of saved.workspaces) {
        const z = Number.isFinite(w && w.z)
          ? Math.max(0, Math.min(ZMAX, Math.trunc(w.z)))
          : ZMAX;
        workspaces.push({
          name: String((w && w.name) || "ws"),
          cx: Math.trunc((w && w.cx) || 0),
          cy: Math.trunc((w && w.cy) || 0),
          z,
          tiles: [],
          sel: -1,
        });
      }
      curWs = Math.max(0, Math.min(Math.trunc(saved.curWs) || 0, workspaces.length - 1));
      tiles = workspaces[curWs].tiles;
      sel = -1;
    }
  }

  // WS名/カメラを永続化する (スロットル付き)。
  function persist() {
    const now = Date.now();
    if (now - lastPersist < 500) return;
    lastPersist = now;
    Nexus.saveState({
      workspaces: workspaces.map((w) => ({ name: w.name, cx: w.cx, cy: w.cy, z: w.z })),
      curWs,
    });
  }

  const saveWs = () => {
    workspaces[curWs].tiles = tiles;
    workspaces[curWs].sel = sel;
    persist();
  };
  const selTile = () => (sel >= 0 && sel < tiles.length ? tiles[sel] : null);

  // 可視セル数 (矩形)。ズームしてもアスペクトは保たれる
  const vw = () => Math.max(1, Math.min(COLS, ZOOMS[cam.z].c));
  const vh = () => Math.max(1, Math.min(gridRows(), ZOOMS[cam.z].r));
  const clampCam = () => {
    cam.cx = Math.max(0, Math.min(COLS - vw(), cam.cx));
    cam.cy = Math.max(0, Math.min(gridRows() - vh(), cam.cy));
  };

  // フォーカス中 (選択中) タイルを画面中央へ。タイルが無ければ現在の中心を保つ。
  // ズーム・フォーカス移動のたびに呼ぶことで、常にフォーカスが中央に来る。
  const centerOnSel = () => {
    const t = selTile();
    const fx = t ? t.col + t.cs / 2 : cam.cx + vw() / 2;
    const fy = t ? t.row + t.rs / 2 : cam.cy + vh() / 2;
    cam.cx = Math.round(fx - vw() / 2);
    cam.cy = Math.round(fy - vh() / 2);
    clampCam();
  };

  // グリッド中央の単一セルへ (新規WS・入室時の起点。タイルはここに置かれる)
  const centerCam = () => {
    cam.cx = Math.floor((COLS - 1) / 2);
    cam.cy = Math.floor((ROWS - 1) / 2);
    cam.z = ZMAX;
    clampCam();
    focusTile.col = cam.cx;
    focusTile.row = cam.cy;
  };

  //@nexus-import "./lib/tiling.js"

  // ---- メニュー (初期画面) ----
  // 白黒基調の最小ダッシュボード。日付/時刻/Workspace/システム状態だけを出す。
  //@nexus-import "./lib/system.js"

  //@nexus-import "./lib/menu.js"
  // フォーカス窓 ↔ 選択タイル を同期する (フォーカス統合)。
  Nexus.on("window-focused", (e) => {
    // 分割で追加中の端末はフォーカス/カメラを動かさない。
    if (pendingFill) return;
    const ti = tiles.findIndex((t) => t.win === e.id);
    if (mode === "ws" && ti >= 0) {
      if (ti !== sel) {
        sel = ti;
        saveWs();
      }
      // 画面外のタイルへフォーカスが移った時だけ追従する (通常は動かさない)
      ensureSelVisible();
    }
    if (mode === "ws") updateOverlay();
  });

  // Marksクリック: メニュー行→入室・作成 / タイル→選択＋窓フォーカス
  Nexus.on("mark", (e) => {
    if (mode === "ws") {
      const tm = /^tile:(\d+)$/.exec(e.name || "");
      if (tm) {
        const i = Number(tm[1]);
        if (i >= 0 && i < tiles.length) {
          sel = i;
          focusSel();
          ensureSelVisible();
          updateOverlay();
          Nexus.relayout();
        }
        return;
      }
    }
    const m = /^menu:ws:(\d+)$/.exec(e.name || "");
    if (m) {
      const i = Number(m[1]);
      if (i >= 0 && i < workspaces.length) {
        reflow = false;
        enterWs(i);
        updateOverlay();
        Nexus.relayout();
      }
      return;
    }
    if (e.name === "menu:new" && mode === "menu") {
      createWs();
    }
    updateOverlay();
    Nexus.relayout();
  });

  // 新規WSはグリッド中央の単一セルから始める (タイルは未作成=非表示)
  let overviewSaved = null;

  const createWs = () => {
    const n = workspaces.length + 1;
    const ws = {
      name: `ws${n}`,
      cx: Math.floor((COLS - 1) / 2),
      cy: Math.floor((ROWS - 1) / 2),
      z: ZMAX,
      tiles: [],
      sel: -1,
    };
    workspaces.push(ws);
    overviewSaved = null;
    enterWs(workspaces.length - 1);
  };

  // 時計・システム状態の更新 (5秒毎)。内容不変時は再描画をスキップする。
  // setInterval はリロード時に自動停止される (旧設定のループ蓄積を防ぐ)。
  refreshSystem();
  Nexus.setInterval(refreshSystem, 5000);

  // ネスト時はCtrl+Alt (実機では ["logo"] 置換でSuper運用)。
  // XKBコード: T=28 Enter=36 Q=24 M=58 N=57 W=25 D=40 O=32 G=42
  // h/j/k/l=43/44/45/46 -/==20/21 1-4=10-13 [/]=34/35 \=51 R=27
  // 矢印: Left=113 Right=114 Up=111 Down=116
  // (コードが合わない場合はログの hotkey candidate: code=N で実測すること)
  await Nexus.setKeybinds([
    { mods: MOD1, code: 28, action: "spawn:foot", repeat: false },
    // アプリランチャー (外部 wofi drun)。A=38
    { mods: MOD1, code: 38, action: "spawn:wofi --show drun", repeat: false },
    // Enter: 端末タイルを1つ追加 (連続実行しない)。Shift併用で空タイル。
    { mods: MOD1, code: 36, action: "emit:tile-add", repeat: false },
    { mods: MOD2, code: 36, action: "emit:tile-add-empty", repeat: false },
    // Q: フォーカス中タイルを削除 (タイルが無ければ窓を閉じる)
    { mods: MOD1, code: 24, action: "emit:tile-del", repeat: false },
    { mods: MOD1, code: 58, action: "emit:menu", repeat: false },
    // ` (grave): 作業空間からメニュー(初期画面)へ戻る
    { mods: MOD1, code: 49, action: "emit:go-menu", repeat: false },
    { mods: MOD1, code: 20, action: "emit:zoom-out" },
    { mods: MOD1, code: 21, action: "emit:zoom-in" },
    { mods: MOD1, code: 32, action: "emit:overview", repeat: false },
    { mods: MOD1, code: 42, action: "emit:overview", repeat: false },
    // I: 開発用インスペクタHUD (窓/marks/エラー) の切替
    { mods: MOD1, code: 31, action: "inspect", repeat: false },
    { mods: MOD2, code: 46, action: "emit:grow-w" },
    { mods: MOD2, code: 43, action: "emit:shrink-w" },
    { mods: MOD2, code: 44, action: "emit:grow-h" },
    { mods: MOD2, code: 45, action: "emit:shrink-h" },
    // タイルのフォーカス移動 (長押しで連続)
    { mods: MOD1, code: 113, action: "emit:tile-left" },
    { mods: MOD1, code: 114, action: "emit:tile-right" },
    { mods: MOD1, code: 111, action: "emit:tile-up" },
    { mods: MOD1, code: 116, action: "emit:tile-down" },
    // 分割(\\)と合成([=縦 ]=横)
    { mods: MOD1, code: 51, action: "emit:tile-split", repeat: false },
    { mods: MOD1, code: 34, action: "emit:tile-merge-v", repeat: false },
    { mods: MOD1, code: 35, action: "emit:tile-merge-h", repeat: false },
    { mods: MOD1, code: 10, action: "emit:ws-1", repeat: false },
    { mods: MOD1, code: 11, action: "emit:ws-2", repeat: false },
    { mods: MOD1, code: 12, action: "emit:ws-3", repeat: false },
    { mods: MOD1, code: 13, action: "emit:ws-4", repeat: false },
    { mods: MOD1, code: 14, action: "emit:ws-5", repeat: false },
    { mods: MOD1, code: 15, action: "emit:ws-6", repeat: false },
    { mods: MOD1, code: 16, action: "emit:ws-7", repeat: false },
    { mods: MOD1, code: 17, action: "emit:ws-8", repeat: false },
    { mods: MOD1, code: 18, action: "emit:ws-9", repeat: false },
    { mods: MOD1, code: 57, action: "emit:ws-new", repeat: false },
    { mods: MOD1, code: 25, action: "emit:ws-del", repeat: false },
    { mods: MOD1, code: 40, action: "emit:menu-del", repeat: false },
  ]);

  // 移動・ズームはタイル同様にアニメーションさせる (出現は即時=タイルと同じ)。
  await Nexus.configure({
    animations: {
      enabled: !REDUCE,
      duration: 220, easing: "cubic-out", fade: true, slide: true,
      // 拡大縮小は端末の文字が伸びるため標準モードでは即時 (reflow)。
      // タイリング確認モードでは従来のズーム演出を維持する。
      zoom: { enabled: TILE_ONLY, duration: 260, easing: "cubic-out" },
      // カメラ移動時のタイル基盤アニメ品質 (タイリング確認モードで使用)
      marks: "high",
    },
    // 端末に窓余白を付ける (タイルに相当)。名前欄は出さない
    window: { margin: WIN_MARGIN, titlebar: false },
    // フォーカス枠はMarksで1つだけ描くため、Rust内蔵のアクティブ枠は切る。
    effects: { radius: WIN_RADIUS, borderWidth: 0 },
  });

  const activeSpot = () => {
    const wins = Nexus.windows();
    const a = wins.find((w) => w.active);
    return a ? { id: a.id, sp: spots[a.id] } : null;
  };

  // メニューでは起動・配置操作を受け付けない (作業空間の作成・選択のみ)
  Nexus.on("key", (e) => {
    console.log(`[atlas] key=${e.name} mode=${mode} cam=(${cam.cx},${cam.cy})${vw()}x${vh()}`);
    if (mode === "menu") {
      switch (e.name) {
        // Enter (または行クリック) で選択中の行を開く。
        case "menu":
        case "tile-add":
          if (menuSel >= workspaces.length) createWs();
          else enterWs(menuSel);
          break;
        // 矢印/左右上下で行を選択する。
        case "tile-up":
        case "tile-left":
          menuSel = (menuSel + workspaces.length) % (workspaces.length + 1);
          break;
        case "tile-down":
        case "tile-right":
          menuSel = (menuSel + 1) % (workspaces.length + 1);
          break;
        case "ws-next": menuSel = (menuSel + 1) % (workspaces.length + 1); break;
        case "ws-prev": menuSel = (menuSel + workspaces.length) % (workspaces.length + 1); break;
      case "ws-1": case "ws-2": case "ws-3": case "ws-4": case "ws-5": case "ws-6": case "ws-7": case "ws-8": case "ws-9": {
        reflow = false;
        const i = Number(e.name.slice(3)) - 1;
        if (i < workspaces.length) enterWs(i);
        break;
      }
        case "ws-new": createWs(); break;
        case "ws-del": case "menu-del": {
          const target = Math.min(menuSel, workspaces.length - 1);
          if (workspaces.length > 1 && target < workspaces.length) {
            workspaces.splice(target, 1);
            curWs = Math.min(curWs, workspaces.length - 1);
            menuSel = Math.min(menuSel, workspaces.length);
          }
          break;
        }
        default:
          return;
      }
      updateOverlay();
      Nexus.relayout();
      return;
    }
    // 作業空間モード
    switch (e.name) {
      case "menu":
      case "go-menu": {
        workspaces[curWs].cx = cam.cx;
        workspaces[curWs].cy = cam.cy;
        workspaces[curWs].z = cam.z;
        saveWs();
        overviewSaved = null;
        mode = "menu";
        menuSel = curWs;
        break;
      }
      case "zoom-out": {
        overviewSaved = null;
        reflow = false;
        if (cam.z > 0) cam.z--;
        // 縮小: 各タイルを本来の大きさへ戻し、フォーカスタイル中心に表示
        applyTilesFit();
        centerOnSel();
        break;
      }
      case "zoom-in": {
        overviewSaved = null;
        reflow = false;
        if (cam.z < ZMAX) cam.z++;
        // 拡大: 各タイルを表示領域に収める (元サイズはbaseに保持)
        applyTilesFit();
        centerOnSel();
        break;
      }
      case "overview":
        // 単一セル⇔グリッド全体をトグル (2回目で元の単セルに戻る)
        if (overviewSaved) {
          cam.cx = overviewSaved.cx;
          cam.cy = overviewSaved.cy;
          cam.z = overviewSaved.z;
          overviewSaved = null;
        } else {
          overviewSaved = { cx: cam.cx, cy: cam.cy, z: cam.z };
          cam.cx = 0;
          cam.cy = 0;
          cam.z = 0;
        }
        applyTilesFit();
        reflow = false;
        break;
      // カメラ移動 (e2e・デバッグ用の内部emit。キーには割り当てない)
      case "pan-left": overviewSaved = null; reflow = false; cam.cx--; break;
      case "pan-right": overviewSaved = null; reflow = false; cam.cx++; break;
      case "pan-up": overviewSaved = null; reflow = false; cam.cy--; break;
      case "pan-down": overviewSaved = null; reflow = false; cam.cy++; break;
      // ---- タイル編集 ----
      case "tile-add":
        // 標準は端末タイル。NEXUS_TILES_ONLY=1 なら空タイル。
        addTileWithTerm();
        break;
      case "tile-add-empty":
        // タイリング確認用: 空タイルだけを追加する (TILE_ONLY時のみ有効)。
        if (TILE_ONLY) {
          addTile();
          clampSel();
        }
        break;
      case "tile-del":
        delTile();
        break;
      case "tile-left": moveSel(-1, 0); break;
      case "tile-right": moveSel(1, 0); break;
      case "tile-up": moveSel(0, -1); break;
      case "tile-down": moveSel(0, 1); break;
      case "tile-split": {
        // 標準は分割でできた新しい区画にも端末を載せる (タイル=端末)。
        // フォーカス/カメラは元の端末に留める (片方が見えなくなるのを防ぐ)。
        const before = tiles.length;
        const orig = selTile();
        const origWin = orig ? orig.win : null;
        splitTile();
        clampSel();
        if (!TILE_ONLY && tiles.length > before) {
          pendingFill = { tile: tiles[tiles.length - 1], focusWin: origWin };
          Nexus.spawn(TILE_TERM);
        }
        break;
      }
      case "tile-merge-v":
        mergeTileVert();
        clampSel();
        break;
      case "tile-merge-h":
        mergeTileHoriz();
        clampSel();
        break;
      case "ws-next": overviewSaved = null; reflow = false; applyWs(curWs + 1); break;
      case "ws-prev": overviewSaved = null; reflow = false; applyWs(curWs - 1); break;
      case "ws-new": createWs(); break;
      case "ws-del": {
        overviewSaved = null;
        if (workspaces.length > 1) {
          workspaces.splice(curWs, 1);
          applyWs(Math.min(curWs, workspaces.length - 1));
        }
        break;
      }
      case "ws-1": case "ws-2": case "ws-3": case "ws-4": case "ws-5": case "ws-6": case "ws-7": case "ws-8": case "ws-9": {
        overviewSaved = null;
        reflow = false;
        const i = Number(e.name.slice(3)) - 1;
        if (i < workspaces.length) applyWs(i);
        break;
      }
      case "grow-w": case "shrink-w": case "grow-h": case "shrink-h": {
        reflow = true;
        const t = selTile();
        if (t) {
          const b = baseOf(t);
          const rows = gridRows();
          const pc = b.cs;
          const pr = b.rs;
          if (e.name === "grow-w") b.cs = Math.min(COLS - t.col, b.cs + 1);
          if (e.name === "shrink-w") b.cs = Math.max(1, b.cs - 1);
          if (e.name === "grow-h") b.rs = Math.min(rows - t.row, b.rs + 1);
          if (e.name === "shrink-h") b.rs = Math.max(1, b.rs - 1);
          if (overlapsTile(t)) {
            b.cs = pc;
            b.rs = pr;
          } else {
            fitTile(t);
            syncSpots();
          }
        }
        break;
      }
      default:
        return;
    }
    clampCam();
    // 作業空間のカメラ・タイルを保存する
    workspaces[curWs].cx = cam.cx;
    workspaces[curWs].cy = cam.cy;
    workspaces[curWs].z = cam.z;
    saveWs();
    updateOverlay();
    Nexus.relayout();
  });

  // 新規窓はタイルへ割り当てる (フォーカスタイル優先、無ければ最寄り空き/新規タイル)。
  Nexus.on("window-opened", (e) => {
    assignTile(e.id);
    reflow = true;
    updateOverlay();
  });

  Nexus.on("window-closed", (e) => {
    closing.delete(e.id);
    const loc = locateWin(e.id);
    detachWin(e.id);
    // 標準モードはタイル=端末。端末が閉じたらタイルも消す (空タイルを残さない)。
    if (!TILE_ONLY && loc) {
      const arr = workspaces[loc.ws].tiles;
      if (arr[loc.idx] && arr[loc.idx].win == null) arr.splice(loc.idx, 1);
      if (loc.ws === curWs) {
        clampSel();
        syncSpots();
      }
    }
    updateOverlay();
    Nexus.relayout();
  });

  // title/appId確定時: タイル所属は変えない (配置はタイルが決める)。
  Nexus.on("window-updated", () => {
    updateOverlay();
  });

  // Ctrl+Alt+左ドラッグの終了: 離した位置のタイルへ窓を移す (占有なら交換)。
  Nexus.on("window-drag-drop", (e) => {
    const out = Nexus.output();
    if (!out || out.w < 100 || out.h < 100) return;
    const cw = out.w / vw();
    const ch = out.h / vh();
    const col = Math.max(0, Math.min(COLS - 1, cam.cx + Math.floor(e.x / cw)));
    const row = Math.max(0, Math.min(gridRows() - 1, cam.cy + Math.floor(e.y / ch)));
    const src = tileOfWin(e.id);
    const dst = tiles.find(
      (t) =>
        col >= t.col &&
        col < t.col + baseOf(t).cs &&
        row >= t.row &&
        row < t.row + baseOf(t).rs,
    );
    if (dst && dst !== src) {
      const other = dst.win;
      dst.win = e.id;
      if (src) src.win = other;
    } else if (!dst && !overlaps(col, row, 1, 1)) {
      const sb = src ? baseOf(src) : null;
      if (src && sb.cs === 1 && sb.rs === 1) {
        src.col = col;
        src.row = row;
      } else {
        detachWin(e.id);
        const t = { col, row, cs: 1, rs: 1, win: e.id, base: { cs: 1, rs: 1 } };
        tiles.push(t);
        sel = tiles.indexOf(t);
      }
    }
    reflow = true;
    syncSpots();
    updateOverlay();
    Nexus.relayout();
  });

  globalThis.__nexus_on_layout = (windows, output) => {
    // メニュー中は全窓を除外する (アプリ操作不可)
    if (mode === "menu") {
      return windows.map((w) => ({ id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true }));
    }
    const rows = gridRows();
    const vc = vw();
    const vr = vh();
    const cw = output.w / vc;
    const ch = output.h / vr;
    // 光学ズーム: ズームアウト中はcanvas=単セル全画面相当を維持し表示だけ縮小。
    // 構造変化 (reflow) 時・単一セル表示は表示サイズでconfigureする。
    const zoomed = vw() > 1 || vh() > 1;
    const out = windows.map((w) => {
      // 閉じている途中の窓は再割当せず隠す (タイル削除時のチラつき防止)。
      if (closing.has(w.id)) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      // フロート窓 (ダイアログ等) はタイルに載せない (Rustがfloat矩形で配置)。
      if (w.floating) {
        clearWinTiles(w.id);
        return {
          id: w.id,
          x: w.floating.x,
          y: w.floating.y,
          w: w.floating.w,
          h: w.floating.h,
          z: 3,
        };
      }
      // 全画面/最大化は出力全体を専有する (タイル配置より優先)。
      if (w.fullscreen || w.maximized) {
        return { id: w.id, x: 0, y: 0, w: output.w, h: output.h, z: w.fullscreen ? 2 : 1 };
      }
      let sp = spots[w.id];
      // 未所属の新しい窓はこのWSのタイルへ割り当てる。
      if (!sp && wsOfWin(w.id) < 0) {
        assignTile(w.id);
        sp = spots[w.id];
      }
      // 他ワークスペース所有の窓は、このWSでは表示しない (別WSへ戻らない)。
      if (wsOfWin(w.id) !== curWs) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      if (!sp) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      // グリッド外にはみ出す割当は収める
      sp.col = Math.max(0, Math.min(COLS - 1, sp.col));
      sp.row = Math.max(0, Math.min(rows - 1, sp.row));
      sp.cs = Math.max(1, Math.min(COLS - sp.col, sp.cs));
      sp.rs = Math.max(1, Math.min(rows - sp.row, sp.rs));
      if (w.active) {
        focusTile.col = sp.col;
        focusTile.row = sp.row;
      }
      // 光学ズーム: ズームアウト中はcanvas=単セル全画面相当を維持し表示だけ縮小。
      // フォーカスタイルは reflow (読める)。ただし全体表示 (cam.z=0) では全タイル光学。
      // 全体表示 (cam.z=0) は端末を縮小表示 (文字ごとミニチュア)。
      // 標準モードの中間ズームは reflow (全文読める)、タイリング確認は非フォーカスを光学。
      const useBuf = zoomed && !reflow && (cam.z === 0 || (TILE_ONLY && !w.active));
      const c0 = Math.max(sp.col, cam.cx);
      const c1 = Math.min(sp.col + sp.cs, cam.cx + vc);
      const r0 = Math.max(sp.row, cam.cy);
      const r1 = Math.min(sp.row + sp.rs, cam.cy + vr);
      if (c0 >= c1 || r0 >= r1) {
        return { id: w.id, x: 0, y: 0, w: 1, h: 1, hidden: true };
      }
      const dw = Math.max(50, Math.round((c1 - c0) * cw));
      const dh = Math.max(50, Math.round((r1 - r0) * ch));
      const p = {
        id: w.id,
        x: Math.round((c0 - cam.cx) * cw),
        y: Math.round((r0 - cam.cy) * ch),
        w: dw,
        h: dh,
        z: w.active ? 1 : 0,
      };
      if (useBuf) {
        // 単セル全画面相当をcanvasに (結合タイルはスパン倍)
        p.bufW = Math.max(50, Math.round(sp.cs * output.w));
        p.bufH = Math.max(50, Math.round(sp.rs * output.h));
      }
      return p;
    });
    reflow = true;
    return out;
  };

  globalThis.__nexus_on_transition = (kind) => {
    // 出現はタイルと同じく即時。移動/ズームはタイルと同じアニメーション。
    if (kind === "open") return { duration: 0, fade: false, slide: false };
    // 拡大縮小は animations.zoom、移動は全体設定に任せる (上書きしない)。
    return {};
  };

  updateOverlay();
  // 出力サイズが確定する前に updateOverlay すると menu はレイアウトできない
  // (out.w < 200 で return)。確定した最初のフレームで一度だけ描き直す。
  // (window-opened等のイベントが来るまで menu が空のままになるのを防ぐ)
  const bootOut = Nexus.output();
  if (!bootOut || bootOut.w < 200 || bootOut.h < 200) {
    let bootTries = 0;
    const off = Nexus.onFrame(() => {
      bootTries += 1;
      const out = Nexus.output();
      if ((out && out.w >= 200 && out.h >= 200) || bootTries > 180) {
        off();
        updateOverlay();
      }
    });
  }
  console.log("[atlas] ready (menu + workspaces)");
})();
