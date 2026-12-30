import { listen } from "@tauri-apps/api/event";
import type { HostKeyPrompt } from "./api";
import { alertDialog, hostKeyDialog, localCityDialog } from "./dialogs";
import { h, icon, iconButton, panelHeader } from "./dom";
import {
  localCity,
  localIp,
  localIpUncertain,
  locateHosts,
  refreshLocation,
} from "./location";
import { mountFiles } from "./panels/files";
import { mountHosts } from "./panels/hosts";
import { mountMap } from "./panels/map";
import { mountMonitor } from "./panels/monitor";
import { mountTerminals } from "./panels/terminals";
import { connectedHosts, on, reloadHosts, store } from "./store";
import "./styles.css";

const element = (id: string) => document.getElementById(id)!;

/**
 * The link activity: its latest line in the status bar, the whole of it in a
 * panel that opens above the bar.
 */
function activity() {
  const clock = (time: Date) => time.toLocaleTimeString([], { hour12: false });
  const list = h("div", { class: "scroll log" });
  const latest = h("span", {});
  const ticker = h(
    "button",
    {
      type: "button",
      class: "ticker mono",
      title: "链路活动",
      "aria-expanded": "false",
      onclick: () => show(popup.hidden !== false),
    },
    h("time", {}),
    latest,
  );
  const popup = h(
    "section",
    { class: "panel log-popup", hidden: true },
    panelHeader("activity", "链路活动", iconButton("close", "关闭", () => show(false))),
    list,
  );
  function show(open: boolean) {
    popup.hidden = !open;
    ticker.setAttribute("aria-expanded", String(open));
  }
  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") show(false);
  });
  window.addEventListener("pointerdown", (event) => {
    const target = event.target as Node;
    if (!popup.hidden && !popup.contains(target) && !ticker.contains(target)) show(false);
  });
  on(["log"], () => {
    const entry = store.log[0];
    ticker.firstElementChild!.textContent = entry ? `${clock(entry.time)} ` : "";
    latest.textContent = entry?.text ?? "";
    latest.className = entry ? `${entry.level}-text` : "";
    list.replaceChildren(
      ...store.log.map((line) =>
        h(
          "p",
          { class: `${line.level}-text`, title: line.time.toLocaleString() },
          h("time", { class: "muted mono" }, clock(line.time)),
          ` ${line.text}`,
        ),
      ),
    );
  });
  return { ticker, popup };
}

function mountStatusBar(root: HTMLElement) {
  const location = h("button", { type: "button", class: "place", title: "设置本机位置", onclick: localCityDialog });
  const count = h("span", { class: "mono" });
  const { ticker, popup } = activity();
  root.append(h("strong", {}, icon("terminal"), "HoloShell"), location, ticker, count, popup);
  const render = () => {
    const ip = localIp();
    location.textContent = `◆ ${localCity().name} · 本机${ip ? ` ${ip}` : ""}${localIpUncertain() ? "（可能是代理出口）" : ""}`;
    count.textContent = `${connectedHosts().length} / ${store.hosts.length} 已连接`;
  };
  on(["hosts", "status", "local"], render);
  render();
}

async function start() {
  mountHosts(element("hosts"));
  mountMap(element("map"));
  mountMonitor(element("stats"), element("processes"));
  mountFiles(element("files"));
  mountTerminals(element("terminals"));
  mountStatusBar(element("statusbar"));

  // Prompts are cancelled by the backend after a while; close them with it.
  await listen<HostKeyPrompt>("hostkey-prompt", ({ payload }) => {
    const dismiss = hostKeyDialog(payload);
    setTimeout(dismiss, 90_000);
  });

  try {
    await reloadHosts();
  } catch (error) {
    alertDialog("读取主机列表失败", String(error));
  }

  // Not awaited: the window is usable while the lookup runs.
  const locate = () => {
    void refreshLocation();
    void locateHosts();
  };
  locate();
  window.addEventListener("online", locate);
}

void start();
