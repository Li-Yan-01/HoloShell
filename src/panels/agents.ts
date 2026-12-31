// HoloLink: where AI tools are let in. Which tools have the app's server
// installed, how far each host is open to them, and what they did.

import { listen } from "@tauri-apps/api/event";
import { api, type AgentEntry, type AgentLevel, type AgentPanel, type AgentPart, type AgentPartName, type AgentTool, type Host } from "../api";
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

/** A tool of the list. */
interface Row {
  id: string;
  name: string;
  /** Two letters in a frame, in place of a logo. */
  code: string;
}

const ROWS: Row[] = [
  { id: "claude-code", name: "Claude Code", code: "CC" },
  { id: "claude-desktop", name: "Claude Desktop", code: "CD" },
  { id: "codex", name: "Codex", code: "CX" },
  { id: "cursor", name: "Cursor", code: "CU" },
  { id: "qoder", name: "Qoder", code: "QO" },
  { id: "workbuddy", name: "WorkBuddy", code: "WB" },
  { id: "deepseek-harness", name: "DeepSeek Harness", code: "DS" },
];

/** What is worth knowing about a tool before it is set up. */
const NOTES: Record<string, string> = {
  "claude-code": "配置写在你的用户目录，对所有项目生效。接入或卸载后要重启它。",
  "claude-desktop": "接入或卸载后，要完全退出 Claude 再重新打开。",
  codex: "写入 Codex 的用户配置。接入或卸载后要重启它。",
  cursor: "写入 Cursor 的全局配置，对所有项目生效。",
  qoder: "写的是 Qoder 命令行版的配置。IDE 版请点「复制配置」，粘贴到它的设置 → MCP 里。",
  workbuddy: "写入 WorkBuddy 的用户级 MCP 配置。保存后在它的「插件 → MCP 服务器」里查看状态。",
  "deepseek-harness": "写入每个档案（profile）的 cordis.patch.yml。DeepSeek Harness 还在预览阶段，格式可能随它的版本变化。",
};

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
  // Everything AI tools do, stopped with one click and let go on with another.
  const pause = h("button", { type: "button", class: "button small", onclick: () => void setPaused(!data?.paused) });
  const header = panelHeader("agent", "智能体接入", status, pause, iconButton("close", "关闭", () => show(false)));
  // After the title, not with the buttons at the far end.
  header.lastElementChild!.before(
    h("span", { class: "ag-tag mono" }, "HOLOLINK"),
    h("span", { class: "ag-what" }, "让 AI 开发工具在后台操作主机列表里的服务器"),
  );
  root.append(header, body);

  const tool = (id: string): AgentTool | undefined => data?.tools.find((entry) => entry.id === id);
  const level = (host: Host): AgentLevel => data?.levels[host.id] ?? "closed";
  /** In by the server alone or by the plugin, which holds the server. */
  const linked = (row: Row) => {
    const found = tool(row.id);
    return (found?.server.installed || found?.plugin?.installed) ?? false;
  };

  async function setAutostart(autostart: boolean) {
    if (!data) return;
    try {
      await api.agentSetAutostart(autostart);
      data.autostart = autostart;
    } catch (error) {
      alertDialog("没能更改", String(error));
    }
    render();
  }

  async function setPaused(paused: boolean) {
    if (!data) return;
    try {
      await api.agentSetPaused(paused);
      data.paused = paused;
      log(paused ? "warn" : "ok", paused ? "已暂停 AI 接入：恢复之前，AI 工具什么都不能做" : "已恢复 AI 接入");
    } catch (error) {
      alertDialog(paused ? "没能暂停" : "没能恢复", String(error));
    }
    render();
  }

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
    const found = tool(row.id);
    if (found?.plugin?.installed) return found.plugin.stale ? "已接入（插件）· 需要更新" : "已接入（插件）";
    if (found?.server.installed) return found.server.stale ? "已接入 · 需要更新" : "已接入";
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
              class: `ag-tool${row.id === selected ? " selected" : ""}${linked(row) ? " linked" : ""}`,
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
      h(
        "label",
        { class: "ag-switch", title: "关掉后，HoloShell 没开时 AI 工具的请求会直接失败" },
        h("input", {
          type: "checkbox",
          checked: data?.autostart ?? true,
          onchange: (event: Event) => void setAutostart((event.target as HTMLInputElement).checked),
        }),
        "HoloShell 没开时，AI 调用会在后台启动它",
      ),
      h("p", { class: "ag-note muted" }, "没列出的工具只要支持 MCP 也能接入，启动命令见 README。"),
    );
  }

  // ---- the picture: tool, gateway, hosts -----------------------------------

  function linkView(row: Row) {
    const open = store.hosts.filter((host) => level(host) !== "closed");
    const shown = open.slice(0, 4);
    const on = linked(row);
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
        h("span", { class: `mono ${on ? "ok-text" : "muted"}` }, on ? "已接入" : "未接入"),
      ),
      h("div", { class: "ag-wire" }, h("span", { class: "muted mono" }, "MCP · stdio"), h("i", { class: on && !data?.paused ? "flow" : "" })),
      h(
        "div",
        { class: `ag-core${data?.listening && !data.paused ? "" : " off"}` },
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
            h("i", { class: data?.paused ? "" : "flow" }),
            h("div", {}, h("span", { class: "mono" }, host.name), h("span", { class: "mono lv" }, label(level(host)))),
          ),
        ),
        open.length > shown.length && h("p", { class: "muted mono" }, `还有 ${open.length - shown.length} 台`),
        !open.length && h("p", { class: "muted" }, "还没有对 AI 开放的服务器"),
      ),
    );
  }

  // ---- what is installed in the tool ---------------------------------------

  const WHAT: Record<AgentPartName, string> = { server: "MCP 服务", skill: "Skill", plugin: "插件" };

  async function install(row: Row, name: AgentPartName) {
    try {
      const preview = await api.agentToolPreview(row.id, name);
      if (!(await agentInstallDialog(row.name, name, preview))) return;
      await api.agentToolInstall(row.id, name);
      log("ok", name === "server" ? `已接入 ${row.name}，重启它后生效` : `已给 ${row.name} 安装${WHAT[name]}，重启它后生效`);
    } catch (error) {
      alertDialog(`没能写入 ${row.name} 的${WHAT[name]}`, String(error));
    }
    await refresh();
  }

  async function uninstall(row: Row, name: AgentPartName, found: AgentPart) {
    const message = {
      server: `将从 ${found.path} 里删掉 HoloShell 的条目，其余内容不动。`,
      skill: `将删除 ${found.path}。`,
      plugin: `将用 ${row.name} 自己的命令移除插件，并删除 ${found.path}。`,
    }[name];
    if (!(await confirmDialog(`从 ${row.name} 卸载${WHAT[name]}`, message, "卸载"))) return;
    try {
      await api.agentToolRemove(row.id, name);
      log("ok", `已从 ${row.name} 卸载${WHAT[name]}`);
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

  const idle = (text: string) => h("button", { type: "button", class: "button", disabled: true }, text);

  /** A button that puts `text()` on the clipboard and says so for a moment. */
  function copier(labelText: string, text: () => Promise<string> | string, look = "primary") {
    const button = h("button", { type: "button", class: `button ${look}` }, labelText);
    button.onclick = async () => {
      let wanted = "";
      try {
        wanted = await text();
        await copyText(wanted);
        button.textContent = "已复制";
        setTimeout(() => (button.textContent = labelText), 1600);
      } catch (error) {
        alertDialog("没能复制到剪贴板", wanted || String(error));
      }
    };
    return button;
  }

  /** One of the things in a tool this app sets up: what it is, how it stands, what can be done. */
  function installed(row: Row, name: AgentPartName, found: AgentPart, where: string, ...more: HTMLElement[]) {
    // With the plugin in, the server and the skill are in it: not offered a second time.
    if (name !== "plugin" && tool(row.id)?.plugin?.installed) {
      return part(WHAT[name], "在插件里", "ok-text", "已随插件安装，不用单独安装", idle("已包含在插件里"));
    }
    const add = (text: string) => h("button", { type: "button", class: "button primary", onclick: () => void install(row, name) }, text);
    const drop = h("button", { type: "button", class: "button", onclick: () => void uninstall(row, name, found) }, "卸载");
    if (!found.installed) return part(WHAT[name], "未安装", "", where, add("安装"), ...more);
    if (found.stale) return part(WHAT[name], "需要更新", "warn-text", where, add("更新"), drop);
    return part(WHAT[name], "已安装", "ok-text", where, drop, ...more);
  }

  function serverPart(row: Row) {
    const found = tool(row.id);
    if (!found) return part("MCP 服务", "未知", "muted", "没有读到这个工具的状态", idle("不可用"));
    // Qoder's IDE takes its servers in a settings page, not from a file.
    const settings = { mcpServers: { holoshell: { command: data?.command ?? "holoshell", args: ["mcp", "--client", row.id] } } };
    const byHand = row.id === "qoder" ? [copier("复制配置", () => JSON.stringify(settings, null, 2), "")] : [];
    return installed(row, "server", found.server, found.server.path, ...byHand);
  }

  function skillPart(row: Row) {
    const found = tool(row.id);
    if (!found?.skill) return part("Skill", "不适用", "muted", "这个工具没有文档写明的 Skill 目录", idle("不适用"));
    return installed(row, "skill", found.skill, found.skill.path);
  }

  function pluginPart(row: Row) {
    const found = tool(row.id);
    if (!found?.plugin) return part("插件", "不适用", "muted", "这个工具没有本应用能做的插件", idle("不适用"));
    return installed(row, "plugin", found.plugin, `${found.plugin.path}（MCP 服务和 Skill 合在一起）`);
  }

  function detail(row: Row) {
    const note = `${tool(row.id)?.detected ? "" : "没有在这台电脑上找到它。"}${NOTES[row.id] ?? ""}`;
    return h(
      "section",
      { class: "ag-box ag-detail", "aria-label": "接入组件" },
      h("div", { class: "ag-title" }, h("h3", {}, row.name), h("span", { class: "muted" }, note)),
      h(
        "div",
        { class: "ag-parts" },
        serverPart(row),
        skillPart(row),
        pluginPart(row),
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
    const paused = data?.paused ?? false;
    status.className = `ag-status mono ${!data?.listening ? "off" : paused ? "paused" : "on"}`;
    status.textContent = !data?.listening ? "网关没有启动" : paused ? "已暂停 · AI 什么都不能做" : "网关运行中 · 仅本机";
    pause.textContent = paused ? "恢复" : "全部暂停";
    pause.className = `button small ${paused ? "primary" : "danger"}`;
    pause.hidden = !data;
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
