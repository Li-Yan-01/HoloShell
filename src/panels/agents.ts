// HoloLink: where AI tools are let in. Which tools have the app's server
// installed, how far each host is open to them, and what they did.

import { listen } from "@tauri-apps/api/event";
import { api, type AgentEntry, type AgentLevel, type AgentPanel, type AgentTool, type Host } from "../api";
import { agentInstallDialog, alertDialog, confirmDialog } from "../dialogs";
import { copyText, h, icon, iconButton, panelHeader } from "../dom";
import { log, on, store } from "../store";

const LEVELS: { id: AgentLevel; label: string; means: string }[] = [
  { id: "closed", label: "关闭", means: "AI 看不到这台服务器" },
  { id: "read", label: "只读", means: "只能查看负载、目录和文件" },
  { id: "confirm", label: "确认", means: "每次改动先问你" },
  { id: "allow", label: "放行", means: "直接执行并记录" },
];

const label = (level: AgentLevel) => LEVELS.find((entry) => entry.id === level)!.label;

/** A tool of the list: one this version sets up, or one that is to come. */
interface Row {
  id: string;
  name: string;
  /** Two letters in a frame, in place of a logo. */
  code: string;
  later?: boolean;
}

const GENERIC = "generic";

const ROWS: Row[] = [
  { id: "claude-code", name: "Claude Code", code: "CC" },
  { id: GENERIC, name: "通用 Agent", code: "AG" },
  { id: "claude-desktop", name: "Claude Desktop", code: "CD", later: true },
  { id: "codex", name: "Codex", code: "CX", later: true },
  { id: "cursor", name: "Cursor", code: "CU", later: true },
  { id: "qoder", name: "Qoder", code: "QO", later: true },
  { id: "deepseek-harness", name: "DeepSeek Harness", code: "DS", later: true },
  { id: "workbuddy", name: "WorkBuddy", code: "WB", later: true },
];

const OPERATIONS: { name: string; does: string; changes?: boolean }[] = [
  { name: "hosts_list", does: "列出服务器" },
  { name: "monitor", does: "查看负载" },
  { name: "file_list", does: "列目录" },
  { name: "file_read", does: "读文件" },
  { name: "download", does: "下载文件" },
  { name: "exec", does: "执行命令", changes: true },
  { name: "file_write", does: "写文件", changes: true },
  { name: "upload", does: "上传文件", changes: true },
];

const OUTCOMES: Record<AgentEntry["outcome"], { text: string; look: string }> = {
  done: { text: "完成", look: "ok-text" },
  failed: { text: "失败", look: "error-text" },
  denied: { text: "未开放", look: "error-text" },
  refused: { text: "已拒绝", look: "warn-text" },
};

const clock = (seconds: number) => new Date(seconds * 1000).toLocaleTimeString([], { hour12: false });

/** The line the status bar shows when an AI tool has done something. */
export function activityLine(entry: AgentEntry) {
  const where = entry.host ? ` → ${entry.host}` : "";
  return `${entry.client}${where}：${entry.action}（${OUTCOMES[entry.outcome].text}）`;
}

/**
 * Fills the panel. It is put away until `toggle` shows it; the answer is
 * whether it shows now.
 */
export function mountAgents(root: HTMLElement): { toggle(): boolean } {
  let data: AgentPanel | null = null;
  let selected = ROWS[0].id;
  let failed = "";

  const status = h("span", { class: "ag-status mono" });
  const body = h("div", { class: "ag-body" });
  const header = panelHeader("agent", "智能体接入", status, iconButton("close", "关闭", () => show(false)));
  // After the title, not with the buttons at the far end.
  header.lastElementChild!.before(
    h("span", { class: "ag-tag mono" }, "HOLOLINK"),
    h("span", { class: "ag-what" }, "让 AI 开发工具在后台操作主机列表里的服务器"),
  );
  root.append(header, body);

  const tool = (id: string): AgentTool | undefined => data?.tools.find((entry) => entry.id === id);
  const level = (host: Host): AgentLevel => data?.levels[host.id] ?? "closed";
  const linked = (row: Row) => tool(row.id)?.installed ?? false;

  async function refresh() {
    try {
      data = await api.agentPanel();
      failed = "";
    } catch (error) {
      failed = String(error);
    }
    render();
  }

  // ---- the tools ----------------------------------------------------------

  function state(row: Row) {
    if (row.later) return "后续版本";
    if (row.id === GENERIC) return "复制配置，手动接入";
    const found = tool(row.id);
    if (found?.installed) return found.stale ? "已接入 · 需要更新" : "已接入";
    return found?.detected ? "已检测到 · 未接入" : "未检测到";
  }

  function toolList() {
    const installed = ROWS.filter(linked).length;
    return h(
      "section",
      { class: "ag-box ag-tools", "aria-label": "AI 工具" },
      h("div", { class: "ag-head" }, h("h3", {}, "AI 工具"), h("span", { class: "muted mono" }, `${installed} 个已接入`)),
      h(
        "div",
        { class: "ag-list scroll" },
        ...ROWS.map((row) =>
          h(
            "button",
            {
              type: "button",
              class: `ag-tool${row.id === selected ? " selected" : ""}${linked(row) ? " linked" : ""}${row.later ? " later" : ""}`,
              "aria-pressed": String(row.id === selected),
              onclick: () => {
                selected = row.id;
                render();
              },
            },
            h("span", { class: "ag-code mono" }, row.code),
            h("span", { class: "ag-name" }, h("strong", {}, row.name), h("span", {}, state(row))),
          ),
        ),
      ),
      h("p", { class: "ag-note muted" }, "没列出的工具，只要支持 MCP，都可以用「通用 Agent」接入。"),
    );
  }

  // ---- the picture: tool, gateway, hosts -----------------------------------

  function linkView(row: Row) {
    const open = store.hosts.filter((host) => level(host) !== "closed");
    const shown = open.slice(0, 4);
    const on = row.id === GENERIC || linked(row);
    return h(
      "div",
      { class: "ag-link" },
      h("span", { class: "ag-corner tl", "aria-hidden": "true" }),
      h("span", { class: "ag-corner br", "aria-hidden": "true" }),
      h("span", { class: "ag-label mono" }, "LINK VIEW"),
      h(
        "div",
        { class: "ag-node" },
        h("span", { class: "muted mono" }, "AI 工具"),
        h("strong", {}, row.name),
        h("span", { class: `mono ${on ? "ok-text" : "muted"}` }, row.id === GENERIC ? "手动接入" : on ? "已接入" : "未接入"),
      ),
      h("div", { class: "ag-wire" }, h("span", { class: "muted mono" }, "MCP · stdio"), h("i", { class: on ? "flow" : "" })),
      h(
        "div",
        { class: `ag-core${data?.listening ? "" : " off"}` },
        h("i", { class: "ring outer", "aria-hidden": "true" }),
        h("i", { class: "ring middle", "aria-hidden": "true" }),
        h("i", { class: "ring inner", "aria-hidden": "true" }),
        h("div", {}, h("strong", { class: "mono" }, "HOLOLINK"), h("span", {}, "网关"), h("span", { class: "muted mono" }, "权限 · 确认 · 记录")),
      ),
      h(
        "div",
        { class: "ag-hosts-out" },
        ...shown.map((host) =>
          h(
            "div",
            { class: `ag-out ${level(host)}` },
            h("i", { class: "flow" }),
            h("div", {}, h("span", { class: "mono" }, host.name), h("span", { class: "mono lv" }, label(level(host)))),
          ),
        ),
        open.length > shown.length && h("p", { class: "muted mono" }, `还有 ${open.length - shown.length} 台`),
        !open.length && h("p", { class: "muted" }, "还没有对 AI 开放的服务器"),
      ),
    );
  }

  // ---- what is installed in the tool ---------------------------------------

  async function install(row: Row) {
    try {
      const preview = await api.agentToolPreview(row.id);
      if (!(await agentInstallDialog(row.name, preview))) return;
      await api.agentToolInstall(row.id);
      log("ok", `已接入 ${row.name}，重启它后生效`);
    } catch (error) {
      alertDialog(`没能接入 ${row.name}`, String(error));
    }
    await refresh();
  }

  async function uninstall(row: Row, found: AgentTool) {
    const sure = await confirmDialog(`从 ${row.name} 卸载`, `将从 ${found.path} 里删掉 HoloShell 的条目，其余内容不动。`, "卸载");
    if (!sure) return;
    try {
      await api.agentToolRemove(row.id);
      log("ok", `已从 ${row.name} 卸载`);
    } catch (error) {
      alertDialog("没能卸载", String(error));
    }
    await refresh();
  }

  function part(name: string, stateText: string, look: string, where: string, ...actions: (HTMLElement | false)[]) {
    return h(
      "div",
      { class: "ag-part" },
      h("div", {}, h("strong", {}, name), h("span", { class: `mono ${look}` }, stateText)),
      h("p", { class: "mono muted" }, where),
      h("div", { class: "ag-actions" }, ...actions),
    );
  }

  const soon = (name: string, where: string) =>
    part(name, "后续版本", "muted", where, h("button", { type: "button", class: "button", disabled: true }, "尚未提供"));

  function serverPart(row: Row) {
    if (row.id === GENERIC) {
      const settings = { mcpServers: { holoshell: { command: data?.command ?? "holoshell", args: data?.args ?? ["mcp"] } } };
      const copy = h("button", { type: "button", class: "button primary" }, "复制配置");
      copy.onclick = async () => {
        try {
          await copyText(JSON.stringify(settings, null, 2));
          copy.textContent = "已复制";
          setTimeout(() => (copy.textContent = "复制配置"), 1600);
        } catch {
          alertDialog("没能复制到剪贴板", JSON.stringify(settings, null, 2));
        }
      };
      return part("MCP 服务", "手动", "info-text", `${settings.mcpServers.holoshell.command} ${settings.mcpServers.holoshell.args.join(" ")}`, copy);
    }
    const found = tool(row.id);
    if (!found) return soon("MCP 服务", "这个工具的自动接入还没有做");
    const where = `${found.path} → mcpServers.holoshell`;
    const add = (text: string) => h("button", { type: "button", class: "button primary", onclick: () => void install(row) }, text);
    const drop = h("button", { type: "button", class: "button", onclick: () => void uninstall(row, found) }, "卸载");
    if (!found.installed) return part("MCP 服务", "未安装", "", where, add("安装"));
    if (found.stale) return part("MCP 服务", "需要更新", "warn-text", where, add("更新"), drop);
    return part("MCP 服务", "已安装", "ok-text", where, drop);
  }

  function detail(row: Row) {
    const note = row.later
      ? "这个工具的自动接入在后续版本提供。它如果支持 MCP，现在可以先用「通用 Agent」的配置手动接入。"
      : row.id === GENERIC
        ? "把这段配置粘贴到工具的 MCP 设置里：它用标准输入输出启动 HoloShell 自带的 MCP 服务。"
        : tool(row.id)?.detected
          ? "配置写在你的用户目录，对所有项目生效。接入或卸载后要重启它。"
          : "没有在这台电脑上找到它。仍然可以写入配置，装好后即可使用。";
    return h(
      "section",
      { class: "ag-box ag-detail", "aria-label": "接入组件" },
      h("div", { class: "ag-title" }, h("h3", {}, row.name), h("span", { class: "muted" }, note)),
      h(
        "div",
        { class: "ag-parts" },
        row.later ? soon("MCP 服务", "AI 通过它调用 HoloShell 的操作") : serverPart(row),
        soon("Skill", "一份说明，告诉 AI 什么时候、怎样用这些操作"),
        soon("插件", "把 MCP 服务和 Skill 打成一个包"),
      ),
      h("span", { class: "ag-label mono" }, "AI 可以调用的操作"),
      h(
        "div",
        { class: "ag-ops" },
        ...OPERATIONS.map((operation) => h("span", { class: `mono${operation.changes ? " changes" : ""}` }, `${operation.name} ${operation.does}`)),
      ),
      h("p", { class: "muted" }, "黄色的操作会改动服务器，只对「确认」和「放行」的服务器开放。密码和私钥不会交给 AI，连接始终由 HoloShell 建立。"),
    );
  }

  // ---- how far each host is open --------------------------------------------

  async function setLevel(host: Host, next: AgentLevel) {
    if (!data || level(host) === next) return;
    try {
      await api.agentSetLevel(host.id, next);
      if (next === "closed") delete data.levels[host.id];
      else data.levels[host.id] = next;
    } catch (error) {
      alertDialog("没能更改开放级别", String(error));
    }
    render();
  }

  function hostList() {
    return h(
      "section",
      { class: "ag-box ag-levels", "aria-label": "服务器开放范围" },
      h("div", { class: "ag-head" }, h("h3", {}, "服务器开放范围"), h("span", { class: "muted mono" }, "默认关闭")),
      h(
        "div",
        { class: "ag-list scroll" },
        ...store.hosts.map((host) =>
          h(
            "div",
            { class: "ag-host" },
            h("div", {}, h("strong", {}, host.name), h("span", { class: "muted mono" }, host.address)),
            h(
              "div",
              { class: "ag-pills", role: "group", "aria-label": `${host.name} 的开放级别` },
              ...LEVELS.map((entry) =>
                h(
                  "button",
                  {
                    type: "button",
                    class: `${entry.id}${level(host) === entry.id ? " on" : ""}`,
                    title: entry.means,
                    "aria-pressed": String(level(host) === entry.id),
                    onclick: () => void setLevel(host, entry.id),
                  },
                  entry.label,
                ),
              ),
            ),
          ),
        ),
        !store.hosts.length && h("p", { class: "ag-note muted" }, "主机列表是空的。先添加连接，再决定哪些对 AI 开放。"),
      ),
      h("p", { class: "ag-note muted" }, LEVELS.map((entry) => `${entry.label}：${entry.means}`).join(" · ")),
    );
  }

  // ---- what they did ------------------------------------------------------------

  function activity() {
    const entries = [...(data?.activity ?? [])].reverse();
    return h(
      "section",
      { class: "ag-box ag-log", "aria-label": "活动记录" },
      h("div", { class: "ag-head" }, h("h3", {}, "活动记录"), h("span", { class: "muted mono" }, `最近 ${entries.length} 条`)),
      entries.length
        ? h(
            "div",
            { class: "scroll" },
            h(
              "table",
              {},
              h("thead", {}, h("tr", {}, h("th", { scope: "col" }, "时间"), h("th", { scope: "col" }, "操作"), h("th", { scope: "col" }, "结果"))),
              h(
                "tbody",
                {},
                ...entries.map((entry) =>
                  h(
                    "tr",
                    { title: entry.detail ?? "" },
                    h("td", { class: "mono muted" }, clock(entry.at)),
                    h(
                      "td",
                      {},
                      h("div", { class: "mono" }, entry.action),
                      h("div", { class: "muted" }, entry.host ? `${entry.client} → ${entry.host}` : entry.client),
                    ),
                    h("td", { class: OUTCOMES[entry.outcome].look }, OUTCOMES[entry.outcome].text),
                  ),
                ),
              ),
            ),
          )
        : h("div", { class: "empty" }, icon("agent"), "AI 工具做过的每一步都会记在这里"),
    );
  }

  // ---- the whole ----------------------------------------------------------------

  function render() {
    if (root.hidden) return;
    status.className = `ag-status mono ${data?.listening ? "on" : "off"}`;
    status.textContent = data?.listening ? "网关运行中 · 仅本机" : "网关没有启动";
    if (!data) {
      body.replaceChildren(h("div", { class: "empty" }, failed || "正在读取…"));
      return;
    }
    const row = ROWS.find((entry) => entry.id === selected) ?? ROWS[0];
    body.replaceChildren(
      toolList(),
      h("div", { class: "ag-centre" }, linkView(row), detail(row)),
      h("div", { class: "ag-side" }, hostList(), activity()),
    );
  }

  function show(shown: boolean) {
    root.hidden = !shown;
    document.dispatchEvent(new CustomEvent("agents-shown", { detail: shown }));
    if (shown) void refresh();
  }

  on(["hosts"], render);
  void listen<AgentEntry>("agent-activity", ({ payload }) => {
    if (!data) return;
    data.activity.push(payload);
    if (data.activity.length > 200) data.activity.shift();
    render();
  });

  return {
    toggle() {
      show(Boolean(root.hidden));
      return !root.hidden;
    },
  };
}
