  const pad2 = (n) => String(n).padStart(2, "0");
  const WEEK = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
  const nowParts = () => {
    const d = new Date();
    return {
      time: `${pad2(d.getHours())}:${pad2(d.getMinutes())}`,
      date: `${d.getFullYear()}.${pad2(d.getMonth() + 1)}.${pad2(d.getDate())} ${WEEK[d.getDay()]}`,
    };
  };
  const esc = (s) =>
    String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

  // システム状態は5秒ごとに更新する。取得できない環境では「—」を出す。
  const sys = { cpu: null, mem: null, battery: null, network: null };
  let sysRefreshing = false;
  const refreshSystem = async () => {
    if (sysRefreshing) return;
    sysRefreshing = true;
    try {
      const [cpu, mem] = await Promise.all([Nexus.stats.cpu(), Nexus.stats.memory()]);
      sys.cpu = cpu;
      sys.mem = mem;
      if (typeof Nexus.stats.battery === "function") sys.battery = await Nexus.stats.battery();
      if (typeof Nexus.stats.network === "function") sys.network = await Nexus.stats.network();
    } catch (e) {
      // 取得失敗時は前回値を維持する (未取得は「—」)。
    } finally {
      sysRefreshing = false;
    }
    if (mode === "menu") updateOverlay();
  };
