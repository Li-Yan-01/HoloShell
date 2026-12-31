// Modal dialogs: host editor, connection progress, host key and confirmation.

import { open } from "@tauri-apps/plugin-dialog";
import { api, type AgentAsk, type AgentPartName, type AgentPreview, type AuthMethod, type Host, type HostKeyPrompt } from "./api";
import { CITIES } from "./cities";
import { h, icon } from "./dom";
import {
  chosenCityCode,
  hostLocation,
  localCity,
  localIp,
  locateHosts,
  setLocalCity,
} from "./location";
import { emit, hostState, log, reloadHosts, sampleLatency, setActive, setStatus, store } from "./store";

export interface Dialog {
  body: HTMLElement;
  title: HTMLElement;
  header: HTMLElement;
  close(): void;
}

const stack: { root: HTMLElement; onEscape: () => void }[] = [];

window.addEventListener(
  "keydown",
  (event) => {
    const top = stack[stack.length - 1];
    if (event.key !== "Escape" || !top) return;
    event.preventDefault();
    event.stopPropagation();
    top.onEscape();
  },
  true,
);

export function dialog(title: string, onEscape?: () => void, variant = ""): Dialog {
  const previousFocus = document.activeElement as HTMLElement | null;
  const heading = h("h3", {}, title);
  const body = h("div", { class: "dialog-body" });
  const close = () => {
    const index = stack.findIndex((entry) => entry.root === root);
    if (index < 0) return;
    stack.splice(index, 1);
    // Focus may have moved on already, to a new terminal for one.
    const held = root.contains(document.activeElement) || document.activeElement === document.body;
    root.remove();
    if (held) previousFocus?.focus();
  };
  const escape = onEscape ?? close;
  const header = h(
    "div",
    { class: "dialog-header" },
    heading,
    h("button", { type: "button", class: "icon-button", "aria-label": "关闭", onclick: escape }, icon("close")),
  );
  const root = h(
    "div",
    { class: `overlay ${variant}` },
    h(
      "div",
      { class: "dialog", role: "dialog", "aria-modal": "true", "aria-label": title },
      header,
      body,
    ),
  );
  stack.push({ root, onEscape: escape });
  document.getElementById("dialogs")!.append(root);
  return { body, title: heading, header, close };
}

const button = (label: string, onclick: () => void, extra = "") =>
  h("button", { type: "button", class: `button ${extra}`, onclick }, label);

const buttons = (...children: HTMLElement[]) =>
  h("div", { class: "dialog-buttons" }, ...children);

export function confirmDialog(
  title: string,
  message: string,
  action: string,
  /** How the button that goes ahead looks: red for what cannot be undone. */
  look = "danger",
): Promise<boolean> {
  return new Promise((resolve) => {
    const finish = (answer: boolean) => {
      modal.close();
      resolve(answer);
    };
    const modal = dialog(title, () => finish(false));
    const cancel = button("取消", () => finish(false));
    modal.body.append(
      h("p", {}, message),
      buttons(cancel, button(action, () => finish(true), look)),
    );
    cancel.focus();
  });
}

export function alertDialog(title: string, message: string) {
  const modal = dialog(title);
  const ok = button("好", () => modal.close(), "primary");
  modal.body.append(h("p", {}, message), buttons(ok));
  ok.focus();
}

export function hostKeyDialog(prompt: HostKeyPrompt): () => void {
  let answered = false;
  const answer = (accept: boolean) => {
    if (answered) return;
    answered = true;
    void api.answerHostKey(prompt.id, accept);
    modal.close();
  };
  const modal = dialog("确认主机指纹", () => answer(false));
  const cancel = button("取消连接", () => answer(false));
  modal.body.append(
    h("p", {}, `首次连接 ${prompt.host}:${prompt.port}，请与服务器管理员核对指纹后再信任。`),
    ...(prompt.otherKeysKnown
      ? [h("p", { class: "warning" }, "注意：此主机已记录过其他类型的密钥，请格外仔细核对。")]
      : []),
    h("p", { class: "mono fingerprint" }, `${prompt.algorithm}\n${prompt.fingerprint}`),
    buttons(cancel, button("信任并连接", () => answer(true), "primary")),
  );
  cancel.focus();
  return () => answer(false);
}

/**
 * An AI tool wants to change something on a host whose changes are asked
 * about one by one. Unanswered, it is turned away when the time is up.
 */
export function agentAskDialog(ask: AgentAsk): void {
  let answered = false;
  const answer = (allow: boolean) => {
    if (answered) return;
    answered = true;
    clearInterval(ticking);
    void api.agentAnswer(ask.id, allow, allow && again.checked);
    modal.close();
  };
  const again = h("input", { type: "checkbox" });
  const modal = dialog(`${ask.client} 请求操作 ${ask.host}`, () => answer(false), "agent-ask");
  const refuse = button("拒绝", () => answer(false), "danger");
  let left = ask.seconds;
  const countdown = h("span", { class: "muted mono" }, `${left} 秒后自动拒绝`);
  const ticking = window.setInterval(() => {
    left -= 1;
    countdown.textContent = `${left} 秒后自动拒绝`;
    if (left <= 0) answer(false);
  }, 1000);
  modal.body.append(
    h("p", { class: "mono fingerprint" }, ask.action),
    h(
      "dl",
      { class: "facts" },
      h("dt", {}, "服务器"),
      h("dd", {}, ask.host, " ", h("span", { class: "muted mono" }, ask.address)),
      h("dt", {}, "发起方"),
      h("dd", {}, ask.client),
      ...(ask.reason
        ? [h("dt", {}, "AI 的说明"), h("dd", {}, ask.reason, h("span", { class: "muted" }, "（AI 自己写的，未经核实）"))]
        : []),
    ),
    // Only a command: the same words do the same thing again.
    ...(ask.rememberable ? [h("label", { class: "again" }, again, `这次 ${ask.client} 会话里，同一条命令不再询问`)] : []),
    h("div", { class: "dialog-buttons" }, countdown, refuse, button("允许", () => answer(true), "primary")),
  );
  refuse.focus();
}

/**
 * What would be written into an AI tool's settings, shown before it is.
 * Resolves to whether the user went ahead.
 */
export function agentInstallDialog(tool: string, part: AgentPartName, preview: AgentPreview): Promise<boolean> {
  return new Promise((resolve) => {
    const finish = (go: boolean) => {
      modal.close();
      resolve(go);
    };
    const words = {
      server: { title: `接入 ${tool}`, lead: "将写入的内容", undo: "可以随时在这里卸载，卸载只删掉上面新增的内容", go: "写入并接入" },
      skill: { title: `给 ${tool} 安装 Skill`, lead: "将新建这个文件", undo: "可以随时在这里卸载，卸载就是删掉这个文件", go: "写入" },
      plugin: {
        title: `给 ${tool} 安装插件`,
        lead: "将在这个文件夹里写入插件，再交给它自己的命令安装",
        undo: "可以随时在这里卸载：用它自己的命令移除插件，再删掉这个文件夹",
        go: "写入并安装",
      },
    }[part];
    const modal = dialog(words.title, () => finish(false), "agent-install");
    const cancel = button("取消", () => finish(false));
    modal.body.append(
      h("p", { class: "muted" }, words.lead),
      h("div", { class: "written" }, h("div", { class: "mono" }, preview.path), h("pre", { class: "mono" }, preview.snippet)),
      h(
        "ul",
        { class: "notes" },
        preview.backup && h("li", {}, "原文件先备份为 ", h("span", { class: "mono" }, preview.backup)),
        part === "plugin" && h("li", {}, "插件里已经有 MCP 服务和 Skill：单独装过的这两项会先卸载"),
        h("li", {}, "不写入任何密码、私钥或服务器地址"),
        h("li", {}, words.undo),
        h("li", {}, `之后重启 ${tool} 才会生效`),
      ),
      buttons(cancel, button(words.go, () => finish(true), "primary")),
    );
    cancel.focus();
  });
}

const connecting = new Set<string>();

/** Connects with a progress dialog. Resolves to whether the host is connected. */
export async function connectHost(host: Host): Promise<boolean> {
  setActive(host.id);
  if (hostState(host.id).status === "connected") return true;
  if (connecting.has(host.id)) return false;
  connecting.add(host.id);

  let finished = false;
  const stop = () => {
    if (!finished) void api.cancelConnect(host.id);
    modal.close();
  };
  const modal = dialog("SSH 连接", stop);
  const route = `${localCity().code} → ${hostLocation(host)?.code ?? "???"}`;
  const state = h("p", { class: "mono warn-text" }, `[ SSH ] Connecting to ${host.name} ...`);
  const bar = h("div", { class: "progress indeterminate" }, h("i"));
  const detail = h("p", { class: "muted" }, "正在握手与认证");
  const action = button("取消连接  Esc", stop);
  modal.body.append(
    h("p", { class: "mono" }, `❯ ssh ${host.username}@${host.address}${host.port === 22 ? "" : ` -p ${host.port}`}`),
    state,
    bar,
    h("div", { class: "split" }, detail, h("span", { class: "muted mono" }, route)),
    buttons(action),
  );
  action.focus();

  setStatus(host.id, "connecting");
  log("warn", `${host.name} 正在握手`);
  try {
    await api.connect(host.id);
    finished = true;
    setStatus(host.id, "connected");
    log("ok", `${host.name} 已连接`);
    modal.title.textContent = "连接成功";
    state.textContent = `[ SSH ] Connected to ${host.name}`;
    state.className = "mono ok-text";
    bar.className = "progress complete";
    detail.textContent = "SSH session established";
    action.textContent = "关闭  Esc";
    // Measured after connecting, so that nothing waits for it.
    void (async () => {
      for (let i = 0; i < 3; i++) {
        await sampleLatency(host.id);
        const { latencyMs } = hostState(host.id);
        if (latencyMs !== undefined) detail.textContent = `SSH session established · ${latencyMs} ms`;
      }
    })();
    // The success state lingers over the terminal that is already opening.
    setTimeout(() => modal.close(), 600);
    return true;
  } catch (error) {
    finished = true;
    const cancelled = String(error) === "已取消";
    setStatus(host.id, cancelled ? "idle" : "failed");
    log(cancelled ? "info" : "error", `${host.name} ${cancelled ? "已取消连接" : "连接失败"}`);
    modal.title.textContent = cancelled ? "已取消" : "连接失败";
    state.textContent = String(error);
    state.className = "mono error-text";
    bar.className = "progress failed";
    detail.textContent = "";
    action.textContent = "关闭  Esc";
    if (cancelled) modal.close();
    return false;
  } finally {
    connecting.delete(host.id);
  }
}

export async function disconnectHost(host: Host) {
  try {
    await api.disconnect(host.id);
  } catch (error) {
    log("error", `${host.name} 断开时出错：${error}`);
  }
  setStatus(host.id, "idle");
  log("info", `${host.name} 已断开`);
}

function field(label: string, control: HTMLElement, hint?: string) {
  return h(
    "label",
    { class: "field" },
    h("span", {}, label),
    control,
    hint ? h("small", {}, hint) : null,
  );
}

export function hostForm(existing?: Host) {
  const modal = dialog(existing ? "编辑主机" : "添加主机");
  const input = (value: string, placeholder = "", type = "text") =>
    h("input", {
      type,
      value,
      placeholder,
      autocomplete: "off",
      autocapitalize: "off",
      spellcheck: false,
    });

  const name = input(existing?.name ?? "", "生产服务器");
  const address = input(existing?.address ?? "", "IP 或域名");
  const port = input(String(existing?.port ?? 22), "22", "number");
  const username = input(existing?.username ?? "", "root");
  const authType = h(
    "select",
    {},
    h("option", { value: "password" }, "密码"),
    h("option", { value: "key" }, "私钥文件"),
    h("option", { value: "agent" }, "ssh-agent"),
  );
  authType.value = existing?.auth.type ?? "password";
  const keyPath = input(existing?.auth.type === "key" ? existing.auth.path : "~/.ssh/id_ed25519");
  const secret = input("", "", "password");
  const browse = button("选择…", async () => {
    const path = await open({ title: "选择私钥文件", multiple: false, directory: false });
    if (path) keyPath.value = path;
  });
  const keyField = field("私钥路径", h("div", { class: "with-button" }, keyPath, browse));
  const secretLabel = h("span");
  const secretField = h(
    "label",
    { class: "field" },
    secretLabel,
    secret,
    h("small", {}, "保存在系统钥匙串中，不写入配置文件"),
  );
  const sync = () => {
    const type = authType.value;
    keyField.hidden = type !== "key";
    secretField.hidden = type === "agent";
    secretLabel.textContent = type === "key" ? "私钥口令（如有）" : "密码";
    secret.placeholder = existing && existing.auth.type === type ? "留空则保持不变" : "";
  };
  authType.addEventListener("change", sync);
  sync();

  const error = h("p", { class: "error-text", role: "alert" });
  const submit = async (event: Event) => {
    event.preventDefault();
    const auth: AuthMethod =
      authType.value === "key"
        ? { type: "key", path: keyPath.value.trim() }
        : { type: authType.value as "password" | "agent" };
    const host: Host = {
      id: existing?.id ?? "",
      name: name.value.trim() || address.value.trim(),
      address: address.value.trim(),
      port: Number(port.value),
      username: username.value.trim(),
      auth,
      location: null,
    };
    try {
      const saved = await api.saveHost(host, secret.value === "" ? null : secret.value);
      modal.close();
      await reloadHosts();
      setActive(saved.id);
      void locateHosts();
    } catch (e) {
      error.textContent = String(e);
    }
  };

  modal.body.append(
    h(
      "form",
      { onsubmit: submit },
      field("名称", name),
      h("div", { class: "row" }, field("地址", address), field("端口", port)),
      field("用户名", username),
      field("认证方式", authType),
      keyField,
      secretField,
      error,
      buttons(
        button("取消", () => modal.close()),
        h("button", { type: "submit", class: "button primary" }, "保存"),
      ),
    ),
  );
  name.focus();
}

export async function deleteHost(host: Host) {
  const confirmed = await confirmDialog(
    "删除主机",
    `删除「${host.name}」及其保存在钥匙串中的密码？此操作无法撤销。`,
    "删除",
  );
  if (!confirmed) return;
  try {
    await api.deleteHost(host.id);
    store.states.delete(host.id);
    await reloadHosts();
    emit("status");
  } catch (error) {
    alertDialog("删除失败", String(error));
  }
}

export function localCityDialog() {
  const modal = dialog("本机位置");
  const select = h(
    "select",
    {},
    h("option", { value: "" }, "自动（按公网 IP 定位）"),
    ...CITIES.map((c) => h("option", { value: c.code }, `${c.name} (${c.code})`)),
  );
  select.value = chosenCityCode();
  const save = () => {
    setLocalCity(select.value);
    modal.close();
  };
  const ip = localIp();
  modal.body.append(
    field(
      "位置",
      select,
      "自动定位会访问 ip.3322.net（备用 ipip.net）和 ipwho.is，它们能看到你的公网 IP；选择固定城市则不再查询本机 IP",
    ),
    ...(ip ? [h("p", { class: "muted mono" }, `当前公网 IP：${ip}`)] : []),
    buttons(button("取消", () => modal.close()), button("保存", save, "primary")),
  );
  select.focus();
}
