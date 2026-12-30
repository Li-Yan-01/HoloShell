import { listen } from "@tauri-apps/api/event";
import type { HostKeyPrompt } from "./api";
import { alertDialog, hostKeyDialog, localCityDialog } from "./dialogs";
import { h, icon, panelHeader } from "./dom";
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

function mountActivity(root: HTMLElement) {
  const list = h("div", { class: "scroll log" });
  root.append(panelHeader("activity", "链路活动"), list);
  on(["log"], () => {
    list.replaceChildren(
      ...store.log.map((entry) =>
        h(
          "p",
          { class: `${entry.level}-text`, title: entry.time.toLocaleString() },
          h("time", { class: "muted mono" }, entry.time.toLocaleTimeString([], { hour12: false })),
          ` ${entry.text}`,
        ),
      ),
    );
  });
}

function mountStatusBar(root: HTMLElement) {
  const location = h("button", { type: "button", title: "设置本机位置", onclick: localCityDialog });
  const count = h("span", { class: "mono" });
  root.append(h("strong", {}, icon("terminal"), "openTerminal"), location, h("span", { class: "spacer" }), count);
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
  mountActivity(element("activity"));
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
