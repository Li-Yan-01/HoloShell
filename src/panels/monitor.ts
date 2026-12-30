// CPU, memory, network, disk and process panels, and the polling behind them.

import { api, type Process, type Snapshot } from "../api";
import { formatBytes, h, panelHeader, type IconName } from "../dom";
import { HISTORY, connectedHosts, emit, hostById, hostState, log, on, setStatus, store } from "../store";

const ACTIVE_INTERVAL = 2000;
const BACKGROUND_INTERVAL = 10000;

const SVG = "http://www.w3.org/2000/svg";

// Charts are SVG, not canvas: redrawing a canvas every few seconds keeps about
// 100 MB of graphics buffers alive in the webview.
function chart(colors: string[]) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", "spark");
  svg.setAttribute("viewBox", `0 0 ${HISTORY - 1} 100`);
  svg.setAttribute("preserveAspectRatio", "none");
  const lines = colors.map((color) => {
    const line = document.createElementNS(SVG, "polyline");
    line.setAttribute("stroke", color);
    svg.append(line);
    return line;
  });
  const update = (series: number[][], max: number) => {
    lines.forEach((line, i) => {
      const values = series[i];
      const points = values
        .map((value, x) => `${HISTORY - values.length + x},${(98 - (Math.min(value, max) / max) * 96).toFixed(1)}`)
        .join(" ");
      // Left alone when unchanged, so that nothing is repainted.
      if (line.getAttribute("points") !== points) line.setAttribute("points", points);
    });
  };
  return { svg, update };
}

function card(parent: HTMLElement, iconName: IconName, title: string) {
  const value = h("div", { class: "stat-value mono" });
  const detail = h("div", { class: "stat-detail muted mono" });
  const body = h("div", { class: "stat-body" }, value);
  parent.append(h("section", { class: "panel stat" }, panelHeader(iconName, title), body));
  return { value, detail, body };
}

export function mountMonitor(stats: HTMLElement, processes: HTMLElement) {
  const cpu = card(stats, "cpu", "CPU");
  const memory = card(stats, "memory", "内存");
  const network = card(stats, "network", "网络");
  const disk = card(stats, "disk", "硬盘");
  const cpuChart = chart(["#6ee7b7"]);
  const netChart = chart(["#60a5fa", "#6ee7b7"]);
  const memoryBar = h("div", { class: "meter" }, h("i"));
  const diskBar = h("div", { class: "meter warm" }, h("i"));
  cpu.body.append(cpuChart.svg);
  network.body.append(netChart.svg);
  memory.body.append(memoryBar, memory.detail);
  disk.body.append(diskBar, disk.detail);

  const os = h("div", { class: "os-line" });
  const rows = h("tbody");
  processes.append(
    panelHeader("list", "系统及进程"),
    os,
    h(
      "div",
      { class: "scroll" },
      h(
        "table",
        { class: "mono" },
        h("thead", {}, h("tr", {}, ...["PID", "进程", "用户", "CPU", "内存"].map((t) => h("th", {}, t)))),
        rows,
      ),
    ),
  );

  const down = h("span", { class: "rx", title: "下行" });
  const up = h("span", { class: "tx", title: "上行" });
  network.value.append(down, up);

  /** Sets a text only where it differs, so that nothing else is laid out or painted again. */
  const write = (element: HTMLElement, text: string) => {
    if (element.textContent !== text) element.textContent = text;
  };

  // The rows stay and take new texts: the list is replaced every two seconds.
  const lines: HTMLTableCellElement[][] = [];
  function list(found: Process[]) {
    while (lines.length > found.length) lines.pop()![0].parentElement!.remove();
    found.forEach((process, i) => {
      if (!lines[i]) {
        lines[i] = ["muted", "", "muted", "accent", ""].map((name) => h("td", { class: name }));
        rows.append(h("tr", {}, ...lines[i]));
      }
      const [pid, command, user, cpuShare, memoryUsed] = lines[i];
      write(pid, String(process.pid));
      write(command, process.command);
      if (command.title !== process.command) command.title = process.command;
      write(user, process.user);
      write(cpuShare, `${process.cpu.toFixed(1)}%`);
      write(memoryUsed, formatBytes(process.memory));
    });
  }

  // Under a map or terminal that fills the window nothing here can be seen.
  const covers = ["map", "terminals"].map((id) => document.getElementById(id)!);
  const covered = () => covers.some((panel) => panel.classList.contains("expanded"));
  let stale = false;
  for (const panel of covers) {
    new MutationObserver(() => stale && render()).observe(panel, { attributes: true, attributeFilter: ["class"] });
  }

  const percent = (value: number | null | undefined) => (value == null ? "—" : `${value.toFixed(1)}%`);
  const meter = (bar: HTMLElement, value: number) => {
    const width = `${value}%`;
    const fill = bar.firstChild as HTMLElement;
    if (fill.style.width !== width) fill.style.width = width;
  };

  function render() {
    stale = covered();
    if (stale) return;
    const host = hostById(store.activeId);
    const state = host ? hostState(host.id) : undefined;
    const snapshot: Snapshot | undefined = state?.snapshot?.supported ? state.snapshot : undefined;

    write(cpu.value, percent(snapshot?.cpuPercent));
    const memoryPercent = snapshot?.memoryTotal ? (snapshot.memoryUsed / snapshot.memoryTotal) * 100 : null;
    write(memory.value, percent(memoryPercent));
    meter(memoryBar, memoryPercent ?? 0);
    write(memory.detail, snapshot ? `${formatBytes(snapshot.memoryUsed)} / ${formatBytes(snapshot.memoryTotal)}` : "");
    const rate = (value: number | null | undefined) => (value == null ? "—" : `${formatBytes(value)}/s`);
    write(down, `↓ ${rate(snapshot?.rxRate)}`);
    write(up, `↑ ${rate(snapshot?.txRate)}`);
    write(disk.value, percent(snapshot?.diskPercent));
    meter(diskBar, snapshot?.diskPercent ?? 0);
    write(disk.detail, snapshot ? `${formatBytes(snapshot.diskUsed)} / ${formatBytes(snapshot.diskTotal)}` : "");
    cpuChart.update([state?.cpu ?? []], 100);
    netChart.update([state?.rx ?? [], state?.tx ?? []], Math.max(1024, ...(state?.rx ?? []), ...(state?.tx ?? [])));

    write(
      os,
      !host
        ? "未选择主机"
        : state?.status !== "connected"
          ? `${host.name} 未连接`
          : !state.snapshot
            ? "正在采集…"
            : state.snapshot.supported
              ? state.snapshot.os
              : `${state.snapshot.os}：监控目前仅支持 Linux`,
    );
    list(snapshot?.processes ?? []);
  }

  const busy = new Set<string>();
  const sampled = new Map<string, number>();
  const failed = new Set<string>();

  async function sample(id: string) {
    busy.add(id);
    sampled.set(id, Date.now());
    const state = hostState(id);
    try {
      const snapshot = await api.monitorSample(id);
      if (state.status !== "connected") return;
      state.snapshot = snapshot;
      const push = (series: number[], value: number | null) => {
        if (value == null) return;
        series.push(value);
        if (series.length > HISTORY) series.shift();
      };
      push(state.cpu, snapshot.cpuPercent);
      push(state.rx, snapshot.rxRate);
      push(state.tx, snapshot.txRate);
      failed.delete(id);
      emit("snapshot");
    } catch (error) {
      const name = hostById(id)?.name ?? id;
      if (String(error) === "主机未连接" && state.status === "connected") {
        setStatus(id, "idle");
        log("error", `${name} 连接已断开`);
      } else if (!failed.has(id)) {
        failed.add(id);
        log("warn", `${name} 监控采集失败：${error}`);
      }
    } finally {
      busy.delete(id);
    }
  }

  function poll() {
    // Nobody is looking: the servers are left alone.
    if (document.hidden) return;
    for (const host of connectedHosts()) {
      const interval = host.id === store.activeId ? ACTIVE_INTERVAL : BACKGROUND_INTERVAL;
      const due = Date.now() - (sampled.get(host.id) ?? 0) >= interval - 100;
      if (due && !busy.has(host.id)) void sample(host.id);
    }
  }

  setInterval(poll, ACTIVE_INTERVAL);
  // Up to date at once on coming back.
  document.addEventListener("visibilitychange", poll);
  on(["status"], poll);
  on(["active", "status", "snapshot", "hosts"], render);
}
