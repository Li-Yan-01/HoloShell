import { listen } from "@tauri-apps/api/event";
import { api, type AgentAsk, type AgentEntry, type HostKeyPrompt } from "./api";
import { agentAskDialog, alertDialog, confirmDialog, hostKeyDialog, localCityDialog } from "./dialogs";
import { copyText, formatBytes, h, icon, iconButton, panelHeader } from "./dom";
import {
  localCity,
  localIp,
  localIpUncertain,
  locateHosts,
  refreshLocation,
} from "./location";
import { activityLine, mountAgents } from "./panels/agents";
import { mountFiles } from "./panels/files";
import { mountHosts } from "./panels/hosts";
import { mountMap } from "./panels/map";
import { mountMonitor } from "./panels/monitor";
import { mountTerminals } from "./panels/terminals";
import { connectedHosts, hostById, hostState, log, on, reloadHosts, store } from "./store";
import "./styles.css";

const element = (id: string) => document.getElementById(id)!;

/** Where the project lives: what the share button hands out. */
const PROJECT_URL = "https://github.com/Li-Yan-01/HoloShell";

/** The buttons at the two ends of the title bar. */
function mountTopBar(start: HTMLElement, end: HTMLElement) {
  const workbench = element("workbench");
  /**
   * A button that puts a column of the workbench away, giving its room to the
   * terminal, and brings it back. What was chosen is remembered.
   */
  function fold(iconName: "sidebar" | "sidebar-left", column: "side" | "tools", holds: string) {
    const button = iconButton(iconName, "", () => show(workbench.classList.contains(`${column}-hidden`)));
    function show(shown: boolean) {
      workbench.classList.toggle(`${column}-hidden`, !shown);
      localStorage.setItem(`${column}Hidden`, shown ? "0" : "1");
      const label = `${shown ? "收起" : "展开"}${holds}`;
      button.title = label;
      button.setAttribute("aria-label", label);
      button.setAttribute("aria-expanded", String(shown));
      button.classList.toggle("active", !shown);
    }
    show(localStorage.getItem(`${column}Hidden`) !== "1");
    return button;
  }

  let restore = 0;
  const share = iconButton("share", "分享项目链接", async () => {
    try {
      await copyText(PROJECT_URL);
      log("ok", `项目链接已复制：${PROJECT_URL}`);
      share.replaceChildren(icon("check"));
      share.title = "链接已复制";
    } catch {
      // Still handed out: it can be read off the status bar.
      log("warn", `没能复制到剪贴板，项目链接：${PROJECT_URL}`);
    }
    clearTimeout(restore);
    restore = window.setTimeout(() => {
      share.replaceChildren(icon("share"));
      share.title = "分享项目链接";
    }, 1600);
  });
  // HoloLink, over the workbench while it shows; its own close button puts it away too.
  const agents = mountAgents(element("agents"));
  const link = iconButton("agent", "智能体接入", () => agents.toggle());
  document.addEventListener("agents-shown", (event) => {
    const shown = (event as CustomEvent<boolean>).detail;
    link.classList.toggle("active", shown);
    link.setAttribute("aria-pressed", String(shown));
  });
  // Each at the end of the title bar that is over its column.
  start.append(fold("sidebar-left", "side", "主机和链路"));
  end.append(updateButton(), link, share, fold("sidebar", "tools", "文件和进程"));
}

/** How often a newer version is looked for while the app stays open. */
const UPDATE_CHECK_EVERY = 6 * 60 * 60 * 1000;
/** How soon it is looked for again when the releases could not be reached; twice as long each time. */
const UPDATE_CHECK_AGAIN = 60 * 1000;
/** Where the newer version found is kept, to be on offer from the first moment of the next start. */
const UPDATE_FOUND = "updateFound";

/** Whether version `a` comes after `b`, by their numbers: "0.1.10" after "0.1.9". */
function comesAfter(a: string, b: string) {
  const numbers = (version: string) => version.split("-")[0].split(".").map((part) => Number.parseInt(part, 10) || 0);
  const [one, other] = [numbers(a), numbers(b)];
  for (let i = 0; i < Math.max(one.length, other.length); i++) {
    const difference = (one[i] ?? 0) - (other[i] ?? 0);
    if (difference) return difference > 0;
  }
  return false;
}

/**
 * Appears once a newer version has been published: an icon like its
 * neighbours, a cloud with an arrow and a dot, in the accent colour. A click downloads the
 * version, puts it in place of this one and starts it; meanwhile the icon
 * gives way to how far the download is. It sits in the title bar, so it is
 * there on the start screen as much as over the workbench.
 */
function updateButton() {
  let version = "";
  const button = iconButton("update", "", () => void install(), "update");
  button.hidden = true;
  /** Three dots that light up in turn: at work, with no telling how far along. */
  const WORKING = "…";
  let shown: string | null | undefined;
  /** The icon, or a few characters in its place while the update comes in. */
  function show(text: string | null, label: string) {
    button.title = label;
    button.setAttribute("aria-label", label);
    // Left alone when the same: the dots would start over with every piece that arrives.
    if (text === shown) return;
    shown = text;
    button.replaceChildren(
      text === null ? icon("update") : text === WORKING ? h("span", { class: "dots" }, h("i"), h("i"), h("i")) : text,
    );
    button.classList.toggle("text", text !== null);
  }
  const offer = () => show(null, `更新到 ${version}`);

  function found(newer: string) {
    // Not while one is coming in: the icon is showing how far that is.
    if (newer === version || button.disabled) return;
    version = newer;
    offer();
    button.hidden = false;
    log("info", `有新版本 ${version}，点右上角的按钮更新`);
  }

  /** What the last look found, on offer before the releases have answered again. */
  async function remembered() {
    const kept = localStorage.getItem(UPDATE_FOUND);
    if (!kept) return;
    try {
      // This app may be that version by now: it was installed.
      if (comesAfter(kept, await api.version())) found(kept);
      else localStorage.removeItem(UPDATE_FOUND);
    } catch {
      // Not offered on a guess.
    }
  }

  let failures = 0;
  async function check() {
    let again = UPDATE_CHECK_EVERY;
    try {
      const update = await api.checkUpdate();
      failures = 0;
      if (update) {
        localStorage.setItem(UPDATE_FOUND, update.version);
        found(update.version);
      } else {
        localStorage.removeItem(UPDATE_FOUND);
        // What was remembered is gone from the releases. Left alone while it is being installed.
        if (!button.disabled) {
          version = "";
          button.hidden = true;
        }
      }
    } catch {
      // No network, or none to the releases: asked again soon, not hours later.
      again = Math.min(UPDATE_CHECK_EVERY, UPDATE_CHECK_AGAIN * 2 ** failures++);
    }
    setTimeout(check, again);
  }

  async function install() {
    const open = connectedHosts().length;
    const ends = open ? `${open} 个连接会断开，未保存的编辑会丢失。` : "";
    const message = `将下载 HoloShell ${version} 并替换当前版本，完成后应用会重新启动。${ends}`;
    if (!(await confirmDialog(`更新到 ${version}`, message, "下载并安装", "primary"))) return;
    button.disabled = true;
    show("0%", `正在下载 ${version}`);
    try {
      await api.installUpdate(({ done, total }) => {
        if (total && done >= total) show(WORKING, `正在安装 ${version}`);
        else if (total) show(`${Math.floor((done / total) * 100)}%`, `正在下载 ${version}`);
        else show(WORKING, `正在下载 ${version}，已收到 ${formatBytes(done)}`);
      });
    } catch (error) {
      alertDialog("更新没有完成", String(error));
      offer();
    }
    button.disabled = false;
  }

  // At once, to be there on the start screen: first what is remembered, then what the releases say now.
  void remembered().then(check);
  return button;
}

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
  /** How long what happened stays on the line before it names the connection in front again. */
  const EVENT_STAYS = 8000;
  let back = 0;
  /** The latest of what happened, with its time. */
  function happened() {
    const entry = store.log[0];
    ticker.firstElementChild!.textContent = entry ? `${clock(entry.time)} ` : "";
    latest.textContent = entry?.text ?? "";
    latest.className = entry ? `${entry.level}-text` : "";
  }
  /**
   * The connection in front and how it stands. This is what the line says at
   * rest: after an event about another host it would otherwise go on naming
   * that one, whichever the user has moved to.
   */
  function inFront() {
    clearTimeout(back);
    back = 0;
    const host = hostById(store.activeId);
    if (!host) return happened();
    const status = hostState(host.id).status;
    const stands = { idle: "未连接", connecting: "正在连接…", connected: "已连接", failed: "连接失败" }[status];
    ticker.firstElementChild!.textContent = "";
    latest.textContent = `${host.name} ${stands}`;
    latest.className = { idle: "muted", connecting: "info-text", connected: "ok-text", failed: "error-text" }[status];
  }
  on(["active"], inFront);
  // Only while the line is at rest: an event is not cut short by what it is about.
  on(["status"], () => {
    if (!back) inFront();
  });
  on(["log"], () => {
    happened();
    clearTimeout(back);
    back = window.setTimeout(inFront, EVENT_STAYS);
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
  // The window buttons of the Mac are at the left end of the title bar.
  document.documentElement.classList.toggle("mac", navigator.userAgent.includes("Mac"));
  mountTopBar(element("topbar-start"), element("topbar-actions"));

  // Prompts are cancelled by the backend after a while; close them with it.
  await listen<HostKeyPrompt>("hostkey-prompt", ({ payload }) => {
    const dismiss = hostKeyDialog(payload);
    setTimeout(dismiss, 90_000);
  });

  // What AI tools ask for and do is shown whether or not their panel is open.
  await listen<AgentAsk>("agent-ask", ({ payload }) => agentAskDialog(payload));
  await listen<AgentEntry>("agent-activity", ({ payload }) => {
    log(payload.outcome === "done" ? "info" : "warn", activityLine(payload));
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
