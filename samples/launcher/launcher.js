// Nexus Launcher (sample).
// アプリ一覧のフィルタ・選択・起動。起動は Nexus.spawn(cmd) のみで行う。
// DOMが無い環境 (compositor内) では定義だけ行う。
(function () {
  const APPS = [
    { name: "Foot Terminal", cmd: "foot", icon: "🖥️" },
    { name: "Alacritty", cmd: "alacritty", icon: "⌨️" },
    { name: "Firefox", cmd: "firefox", icon: "🦊" },
    { name: "Files", cmd: "nautilus", icon: "📁" },
    { name: "Editor", cmd: "gnome-text-editor", icon: "📝" },
    { name: "Monitor", cmd: "gnome-system-monitor", icon: "📊" },
  ];

  const state = { query: "", selected: 0, filtered: APPS.slice() };

  function applyFilter() {
    const q = state.query.trim().toLowerCase();
    state.filtered = APPS.filter(
      (a) => a.name.toLowerCase().includes(q) || a.cmd.toLowerCase().includes(q),
    );
    state.selected = 0;
  }

  function render() {
    const grid = document.getElementById("app-grid");
    grid.textContent = "";
    if (state.filtered.length === 0) {
      const div = document.createElement("div");
      div.className = "empty";
      div.textContent = "No match";
      grid.appendChild(div);
      return;
    }
    state.filtered.forEach((app, i) => {
      const btn = document.createElement("button");
      btn.className = "app-btn" + (i === state.selected ? " selected" : "");
      const icon = document.createElement("span");
      icon.className = "icon";
      icon.textContent = app.icon;
      const name = document.createElement("span");
      name.className = "name";
      name.textContent = app.name;
      const cmd = document.createElement("span");
      cmd.className = "cmd";
      cmd.textContent = app.cmd;
      btn.append(icon, name, cmd);
      btn.addEventListener("click", () => launch(i));
      grid.appendChild(btn);
    });
  }

  function launch(i) {
    const app = state.filtered[i];
    if (!app) return;
    Nexus.log(`launcher: spawn ${app.cmd}`);
    Nexus.spawn(app.cmd);
  }

  function onKey(e) {
    // IME変換確定のEnter (keyCode 229) は横取りしない
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === "ArrowDown" || e.key === "ArrowRight") {
      state.selected = Math.min(state.selected + 1, state.filtered.length - 1);
      render();
      e.preventDefault();
    } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
      state.selected = Math.max(state.selected - 1, 0);
      render();
      e.preventDefault();
    } else if (e.key === "Enter") {
      launch(state.selected);
    } else if (e.key === "Escape") {
      Nexus.log("launcher: dismiss requested (host closes the overlay)");
    }
  }

  function init() {
    const search = document.getElementById("search");
    search.addEventListener("input", () => {
      state.query = search.value;
      applyFilter();
      render();
    });
    // タイルにフォーカスが移っても矢印操作できるようdocument委譲。
    // 文字入力はinputイベント側が処理するためここではpreventDefaultしない。
    document.addEventListener("keydown", onKey);
    render();
    search.focus();
    Nexus.log("launcher sample ready");
  }

  if (typeof document !== "undefined") {
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", init);
    } else {
      init();
    }
  }

  // 将来のcompositor内利用・テスト用フック
  globalThis.NexusLauncher = { APPS, state, applyFilter, launch };
})();
