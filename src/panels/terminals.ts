// Tabbed terminals: SSH shells and shells on this computer.

import { listen } from "@tauri-apps/api/event";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { api, type Host } from "../api";
import { connectHost, disconnectHost } from "../dialogs";
import { h, icon, iconButton, popupMenu } from "../dom";
import {
  connectedHosts,
  emit,
  hostById,
  hostState,
  log,
  on,
  setActive,
  store,
  type ShellDirectory,
} from "../store";

interface Tab {
  id: string;
  hostId: string | null;
  title: string;
  terminal: Terminal;
  fit: FitAddon;
  element: HTMLElement;
  alive: boolean;
  /** What the shell last said about where it is. */
  directory?: ShellDirectory;
  /** The host name in the first prompt title: that of the server itself. */
  machine?: string;
  /** A line was entered and the shell has not answered in full yet. */
  entered?: boolean;
  quiet?: ReturnType<typeof setTimeout>;
}

const REPORT_EVERY = 32 * 1024;

/** How long output has to pause to count as finished. */
const QUIET = 60;

/**
 * The default prompts of most Linux systems put `user@host:directory` in the
 * window title, which names the directory without asking the server.
 */
function readTitle(tab: Tab, title: string) {
  const match = /^([\w.-]+)@([\w.-]+):\s?([~/].*)$/.exec(title);
  if (!match) return;
  const [, user, machine, path] = match;
  tab.machine ??= machine;
  // A title from another machine, over a nested `ssh` or inside a container,
  // names a directory this file list cannot show.
  if (machine === tab.machine) announce(tab, { user, path });
}

function announce(tab: Tab, directory: ShellDirectory) {
  tab.directory = directory;
  tab.entered = false;
  clearTimeout(tab.quiet);
  if (current !== tab) return;
  store.terminal = { id: tab.id, hostId: tab.hostId, directory };
  emit("directory");
}

const tabs: Tab[] = [];
let current: Tab | null = null;
let tabBar: HTMLElement;
let screens: HTMLElement;
let empty: HTMLElement;
/** Exit events that arrived before the tab finished opening. */
const exited = new Set<string>();

function end(tab: Tab, reason: string) {
  if (!tab.alive) return;
  tab.alive = false;
  tab.terminal.write(`\r\n\x1b[90m[${reason}]\x1b[0m\r\n`);
  renderTabs();
}

function select(tab: Tab | null) {
  current = tab;
  for (const other of tabs) other.element.hidden = other !== tab;
  empty.hidden = tab !== null;
  renderTabs();
  store.terminal = tab && { id: tab.id, hostId: tab.hostId, directory: tab.directory };
  emit("terminal");
  if (!tab) return;
  tab.fit.fit();
  tab.terminal.focus();
  if (tab.hostId) setActive(tab.hostId);
}

function close(tab: Tab) {
  const index = tabs.indexOf(tab);
  if (index < 0) return;
  tabs.splice(index, 1);
  void api.termClose(tab.id);
  tab.terminal.dispose();
  tab.element.remove();
  select(current === tab ? (tabs[Math.max(0, index - 1)] ?? null) : current);
}

export function openTerminal(hostId: string | null) {
  const host = hostById(hostId);
  const id = crypto.randomUUID();
  const terminal = new Terminal({
    cursorBlink: true,
    fontFamily: '"SF Mono", Menlo, Monaco, "PingFang SC", monospace',
    fontSize: 13,
    lineHeight: 1.25,
    scrollback: 5000,
    theme: {
      background: "#0a1217",
      foreground: "#d5e3e0",
      cursor: "#6ee7b7",
      selectionBackground: "#24463c",
      green: "#6ee7b7",
      blue: "#60a5fa",
      yellow: "#fbbf24",
      red: "#f87171",
    },
  });
  const fit = new FitAddon();
  terminal.loadAddon(fit);
  const element = h("div", { class: "terminal-screen" });
  screens.append(element);
  terminal.open(element);
  const number = tabs.filter((t) => t.hostId === hostId).length;
  const tab: Tab = {
    id,
    hostId,
    title: `${host?.name ?? "本地"}${number ? ` (${number + 1})` : ""}`,
    terminal,
    fit,
    element,
    alive: true,
  };
  tabs.push(tab);
  select(tab);

  terminal.onData((data) => {
    if (tab.alive) void api.termWrite(id, data).catch(() => end(tab, "会话已结束"));
    if (data.includes("\r")) {
      tab.entered = true;
      emit("enter");
    }
  });
  terminal.onTitleChange((title) => readTitle(tab, title));
  // Shells with the usual integration report it as `file://host/path`.
  terminal.parser.registerOscHandler(7, (data) => {
    const path = /^file:\/\/[^/]*(\/.*)$/.exec(data)?.[1];
    if (path) {
      try {
        announce(tab, { path: decodeURIComponent(path) });
      } catch {
        // Not URL encoded after all.
      }
    }
    return true;
  });
  // Shown output is reported in steps: the backend sends no further ahead
  // than a few of these.
  let unreported = 0;
  const report = (bytes: number) => {
    unreported += bytes;
    if (unreported < REPORT_EVERY) return;
    void api.termShown(id, unreported).catch(() => {});
    unreported = 0;
  };
  const received = () => {
    if (!tab.entered || current !== tab) return;
    clearTimeout(tab.quiet);
    tab.quiet = setTimeout(() => {
      tab.entered = false;
      emit("output");
    }, QUIET);
  };
  terminal.onResize(({ cols, rows }) => {
    if (tab.alive) void api.termResize(id, cols, rows).catch(() => {});
  });
  api
    // The callback runs once the bytes are parsed, so a title in them is read.
    .termOpen(id, hostId, terminal.cols, terminal.rows, (bytes) =>
      terminal.write(bytes, () => {
        report(bytes.length);
        received();
      }),
    )
    .then(() => {
      if (exited.delete(id)) end(tab, "会话已结束");
      // The panel may have been resized while the shell was opening.
      else {
        void api.termResize(id, terminal.cols, terminal.rows);
        if (current === tab) emit("terminal");
      }
      // Closed while opening: the backend session must not be left behind.
      if (!tabs.includes(tab)) void api.termClose(id);
    })
    .catch((error) => {
      tab.alive = false;
      terminal.write(`\x1b[31m无法打开终端：${String(error)}\x1b[0m\r\n`);
      log("error", `无法打开终端：${error}`);
      renderTabs();
    });
}

export async function connectAndOpen(host: Host): Promise<boolean> {
  const connected = await connectHost(host);
  if (connected) openTerminal(host.id);
  return connected;
}

function newTabMenu(anchor: HTMLElement) {
  popupMenu(anchor, [
    { label: "本地终端", run: () => openTerminal(null) },
    ...connectedHosts().map((host) => ({ label: host.name, run: () => openTerminal(host.id) })),
  ]);
}

const expanded = () => document.getElementById("terminals")!.classList.contains("expanded");

function renderTabs() {
  const add = iconButton("plus", "新建终端", () => newTabMenu(add));
  const host = hostById(current?.hostId ?? null);
  tabBar.replaceChildren(
    ...tabs.map((tab) =>
      h(
        "div",
        { class: `tab${tab === current ? " selected" : ""}${tab.alive ? "" : " dead"}` },
        h(
          "button",
          { type: "button", class: "tab-title", onclick: () => select(tab) },
          icon(tab.hostId ? "terminal" : "monitor"),
          h("span", {}, tab.title),
          h("i", { class: "dot" }),
        ),
        iconButton("close", `关闭 ${tab.title}`, () => close(tab)),
      ),
    ),
    add,
    h(
      "div",
      { class: "actions" },
      current && h("span", { class: "muted mono" }, current.hostId ? "SSH" : "LOCAL"),
      host &&
        hostState(host.id).status === "connected" &&
        iconButton("power", `断开 ${host.name}`, () => void disconnectHost(host)),
      iconButton(expanded() ? "shrink" : "expand", expanded() ? "还原终端" : "放大终端", () => {
        document.getElementById("terminals")!.classList.toggle("expanded");
        renderTabs();
        current?.terminal.focus();
      }),
    ),
  );
}

export function mountTerminals(root: HTMLElement) {
  tabBar = h("div", { class: "tab-bar" });
  empty = h(
    "div",
    { class: "empty" },
    h("p", {}, "双击主机即可连接并打开终端"),
    h("button", { type: "button", class: "button", onclick: () => openTerminal(null) }, "打开本地终端"),
  );
  screens = h("div", { class: "screens" }, empty);
  root.append(tabBar, screens);
  renderTabs();

  let pending = 0;
  new ResizeObserver(() => {
    cancelAnimationFrame(pending);
    pending = requestAnimationFrame(() => current?.fit.fit());
  }).observe(screens);

  void listen<string>("term-exit", ({ payload }) => {
    const tab = tabs.find((t) => t.id === payload);
    if (tab) end(tab, "会话已结束");
    else exited.add(payload);
  });

  on(["status"], () => {
    for (const tab of tabs) {
      if (tab.hostId && hostState(tab.hostId).status !== "connected") end(tab, "连接已断开");
    }
    renderTabs();
  });
}
