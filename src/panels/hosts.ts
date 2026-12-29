import type { Host } from "../api";
import { deleteHost, disconnectHost, hostForm } from "../dialogs";
import { formatBytes, h, icon, iconButton, panelHeader } from "../dom";
import { hostLocation } from "../location";
import { hostState, on, setActive, store } from "../store";
import { connectAndOpen, openTerminal } from "./terminals";

export function mountHosts(root: HTMLElement) {
  const list = h("div", { class: "scroll" });
  const search = h("input", {
    class: "filter",
    type: "search",
    placeholder: "按名称、地址或城市过滤",
    hidden: true,
    oninput: () => render(),
  });
  const toggleSearch = () => {
    search.hidden = !search.hidden;
    search.value = "";
    if (!search.hidden) search.focus();
    render();
  };
  root.append(
    panelHeader(
      "server",
      "主机列表",
      iconButton("search", "搜索主机", toggleSearch),
      iconButton("plus", "添加主机", () => hostForm()),
    ),
    search,
    list,
  );

  function item(host: Host) {
    const state = hostState(host.id);
    const connected = state.status === "connected";
    const snapshot = state.snapshot;
    const stop = (action: () => void) => (event: Event) => {
      event.stopPropagation();
      action();
    };
    return h(
      "div",
      {
        class: `host ${state.status}${host.id === store.activeId ? " active" : ""}`,
        tabIndex: 0,
        "data-id": host.id,
        onclick: () => setActive(host.id),
        ondblclick: () => void connectAndOpen(host),
        onkeydown: (event: KeyboardEvent) => {
          if (event.key === "Enter" && event.target === event.currentTarget) void connectAndOpen(host);
        },
      },
      h("div", { class: "host-icon" }, icon("server"), h("i", { class: "dot" })),
      h(
        "div",
        { class: "host-info" },
        h("strong", {}, host.name),
        h("span", { class: "mono" }, `${host.username}@${host.address}${host.port === 22 ? "" : `:${host.port}`}`),
        h(
          "span",
          { class: "muted" },
          snapshot?.supported
            ? `${formatBytes(snapshot.memoryTotal)} · ${snapshot.cpuCount} 核 · ${formatBytes(snapshot.diskTotal)}`
            : host.lan
              ? "局域网"
              : (hostLocation(host)?.name ?? "位置未知"),
        ),
      ),
      connected &&
        h(
          "span",
          { class: "latency mono", title: "SSH 往返时间（经由当前网络路径）" },
          state.latencyMs === undefined ? "" : `${state.latencyMs} ms`,
        ),
      h(
        "div",
        { class: "host-actions" },
        connected
          ? iconButton("terminal", "打开终端", stop(() => openTerminal(host.id)))
          : iconButton("link", "连接", stop(() => void connectAndOpen(host))),
        connected && iconButton("power", "断开连接", stop(() => void disconnectHost(host))),
        iconButton("edit", "编辑", stop(() => hostForm(host))),
        iconButton("trash", "删除", stop(() => void deleteHost(host))),
      ),
    );
  }

  function group(title: string, hosts: Host[]) {
    if (!hosts.length) return [];
    return [h("div", { class: "group" }, `${title} / ${String(hosts.length).padStart(2, "0")}`), ...hosts.map(item)];
  }

  function render() {
    const query = search.value.trim().toLowerCase();
    const hosts = store.hosts.filter((host) =>
      `${host.name} ${host.address} ${hostLocation(host)?.name ?? ""} ${hostLocation(host)?.code ?? ""}`
        .toLowerCase()
        .includes(query),
    );
    const isConnected = (host: Host) => hostState(host.id).status === "connected";
    const scroll = list.scrollTop;
    list.replaceChildren(
      ...group("已连接", hosts.filter(isConnected)),
      ...group("可用主机", hosts.filter((host) => !isConnected(host))),
    );
    if (!store.hosts.length) {
      list.append(
        h(
          "div",
          { class: "empty" },
          h("p", {}, "还没有主机"),
          h("button", { type: "button", class: "button primary", onclick: () => hostForm() }, "添加第一台主机"),
        ),
      );
    }
    list.scrollTop = scroll;
  }

  // Snapshots arrive every few seconds; only redraw when the summary appears,
  // so that hovering and double clicks are not interrupted.
  let summaries = "";
  on(["snapshot"], () => {
    const next = store.hosts.map((host) => hostState(host.id).snapshot?.memoryTotal ?? 0).join();
    if (next !== summaries) render();
    summaries = next;
  });
  on(["hosts", "status"], render);
  // Only the figure changes: the rows stay, so clicks are not interrupted.
  on(["latency"], () => {
    for (const row of list.querySelectorAll<HTMLElement>(".host")) {
      const figure = row.querySelector(".latency");
      const latency = hostState(row.dataset.id!).latencyMs;
      if (figure && latency !== undefined) figure.textContent = `${latency} ms`;
    }
  });
  on(["active"], () => {
    // Toggle the class in place: rebuilding between clicks would lose dblclick.
    for (const element of list.querySelectorAll<HTMLElement>(".host")) {
      element.classList.toggle("active", element.dataset.id === store.activeId);
    }
  });
}
