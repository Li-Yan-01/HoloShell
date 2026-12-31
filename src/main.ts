import { listen } from "@tauri-apps/api/event";
import { api, type HostKeyPrompt } from "./api";
import { alertDialog, confirmDialog, hostKeyDialog, localCityDialog } from "./dialogs";
import { formatBytes, h, icon, iconButton, panelHeader } from "./dom";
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
import { connectedHosts, log, on, reloadHosts, store } from "./store";
import "./styles.css";

const element = (id: string) => document.getElementById(id)!;

/** Where the project lives: what the share button hands out. */
const PROJECT_URL = "https://github.com/Li-Yan-01/HoloShell";

async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // A webview that keeps the clipboard to itself still obeys the old command.
    const field = h("textarea", { value: text, style: "position: fixed; opacity: 0" });
    document.body.append(field);
    field.select();
    const copied = document.execCommand("copy");
    field.remove();
    if (!copied) throw new Error("clipboard refused");
  }
}

/** The buttons at the right end of the title bar. */
function mountTopBar(root: HTMLElement) {
  const workbench = element("workbench");
  // The file manager and the processes give their column to the terminal.
  const fold = iconButton("sidebar", "", () => show(workbench.classList.contains("tools-hidden")));
  function show(shown: boolean) {
    workbench.classList.toggle("tools-hidden", !shown);
    localStorage.setItem("toolsHidden", shown ? "0" : "1");
    const label = shown ? "收起文件和进程" : "展开文件和进程";
    fold.title = label;
    fold.setAttribute("aria-label", label);
    fold.setAttribute("aria-expanded", String(shown));
    fold.classList.toggle("active", !shown);
  }
  show(localStorage.getItem("toolsHidden") !== "1");

  let restore = 0;
  const share = iconButton("share", "分享项目链接", async () => {
    try {
      await copy(PROJECT_URL);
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
  root.append(updateButton(), share, fold);
}

/** How often a newer version is looked for while the app stays open. */
const UPDATE_CHECK_EVERY = 6 * 60 * 60 * 1000;

/**
 * Appears once a newer version has been published. A click downloads it, puts
 * it in place of this one and starts it.
 */
function updateButton() {
  const label = h("span", {});
  const button = h("button", { type: "button", class: "button small primary update", hidden: true }, icon("download"), label);
  let version = "";
  const offer = () => (label.textContent = `更新 ${version}`);

  async function check() {
    try {
      const found = await api.checkUpdate();
      if (!found || found.version === version) return;
      version = found.version;
      offer();
      button.title = `下载并安装 HoloShell ${version}`;
      button.hidden = false;
      log("info", `有新版本 ${version}，点右上角的按钮更新`);
    } catch {
      // No network, or none to the releases: asked again later.
    }
  }

  button.onclick = async () => {
    const open = connectedHosts().length;
    const ends = open ? `${open} 个连接会断开，未保存的编辑会丢失。` : "";
    const message = `将下载 HoloShell ${version} 并替换当前版本，完成后应用会重新启动。${ends}`;
    if (!(await confirmDialog(`更新到 ${version}`, message, "下载并安装", "primary"))) return;
    button.disabled = true;
    try {
      await api.installUpdate(({ done, total }) => {
        label.textContent = !total ? `下载 ${formatBytes(done)}` : done < total ? `下载 ${Math.floor((done / total) * 100)}%` : "正在安装…";
      });
    } catch (error) {
      alertDialog("更新没有完成", String(error));
      offer();
    }
    button.disabled = false;
  };

  // Not at once: the first seconds belong to the window and the host list.
  setTimeout(check, 3000);
  setInterval(check, UPDATE_CHECK_EVERY);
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
  mountTopBar(element("topbar-actions"));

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
