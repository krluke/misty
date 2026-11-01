// Nexus Taskbar (sample).
// 動作: Nexus.windows() の一覧をボタン化し、Nexus.on で追従する。
// DOMが無い環境 (compositor内) では何もせず、API呼び出しだけ成立させる。
(function () {
  const state = { windows: [] };

  function labelFor(w) {
    return w.title || w.appId || `Window ${w.id}`;
  }

  function renderList() {
    const list = document.getElementById("window-list");
    list.textContent = "";
    for (const w of state.windows) {
      const btn = document.createElement("button");
      btn.className = "win-btn" + (w.active ? " active" : "");
      const dot = document.createElement("span");
      dot.className = "dot";
      const text = document.createElement("span");
      text.textContent = labelFor(w);
      btn.append(dot, text);
      btn.addEventListener("click", () => Nexus.focus(w.id));
      list.appendChild(btn);
    }
    document.getElementById("window-count").textContent = `${state.windows.length}`;
  }

  function renderClock() {
    const d = new Date();
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    document.getElementById("clock").textContent = `${hh}:${mm}`;
  }

  function refresh() {
    try {
      state.windows = Nexus.windows();
    } catch (err) {
      Nexus.log("taskbar refresh failed: " + err);
      return;
    }
    if (typeof document === "undefined") return;
    document.title = `Nexus Taskbar (${state.windows.length})`;
    renderList();
  }

  async function clockLoop() {
    if (typeof document === "undefined") return;
    renderClock();
    const wait = 1000 - (Date.now() % 1000);
    await Nexus.sleep(wait);
    clockLoop();
  }

  function init() {
    Nexus.on("window-opened", refresh);
    Nexus.on("window-closed", refresh);
    // ブリッジ経由時は初回スナップショット到着で再描画する
    Nexus.on("bridge-ready", refresh);
    document
      .getElementById("launcher-btn")
      .addEventListener("click", () => Nexus.spawn("foot"));
    refresh();
    clockLoop();
    Nexus.log("taskbar sample ready");
  }

  // compositor内などDOMが無い環境では初期化だけスキップする
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", init);
    } else {
      init();
    }
  }

  // 将来のcompositor内利用・テスト用フック
  globalThis.NexusTaskbar = { state, refresh };
})();
