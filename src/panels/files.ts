// SFTP file manager for the active host.

import { open, save } from "@tauri-apps/plugin-dialog";
import { api, type FileEntry, type Progress, type SearchMatch } from "../api";
import { alertDialog, confirmDialog, dialog } from "../dialogs";
import { formatBytes, h, icon, iconButton, panelHeader, popupMenu, type IconName } from "../dom";
import { transferRoute } from "../location";
import { createSearch } from "./search";
import { emit, hostById, hostState, log, on, setActive, store, type TransferState } from "../store";

const join = (dir: string, name: string) => `${dir.replace(/\/+$/, "")}/${name}`;
const parent = (path: string) => path.replace(/\/[^/]+\/?$/, "") || "/";
const onMac = navigator.userAgent.includes("Mac");
/** Rows built at a time: a directory can hold tens of thousands of entries. */
const ROWS_AT_ONCE = 200;

export function mountFiles(root: HTMLElement) {
  /** Last visited directory of each host; empty means the login directory. */
  const paths = new Map<string, string>();
  const homes = new Map<string, string>();
  let entries: FileEntry[] = [];
  let shownHost: string | null = null;
  let request = 0;

  const hostName = h("span", { class: "muted" });
  const pathInput = h("input", {
    class: "mono",
    "aria-label": "远程路径",
    spellcheck: false,
    onkeydown: (event: KeyboardEvent) => {
      if (event.key === "Enter") go(pathInput.value.trim());
    },
  });
  const list = h("div", { class: "scroll" });
  const footer = h("span", { class: "muted mono" });
  const uploadButton = h(
    "button",
    {
      type: "button",
      class: "button small",
      onclick: () => {
        // Only the macOS panel can offer files and folders at once.
        if (onMac) return void upload();
        popupMenu(
          uploadButton,
          [
            { label: "上传文件", run: () => void upload(false) },
            { label: "上传文件夹", run: () => void upload(true) },
          ],
          "above",
        );
      },
    },
    icon("upload"),
    "上传",
  );
  // Keeps the listing on the directory the front terminal is in.
  let following = localStorage.getItem("followDirectory") === "1";
  let pending: ReturnType<typeof setTimeout>[] = [];
  let unsupported = "";
  const followSwitch = h(
    "button",
    {
      type: "button",
      role: "switch",
      class: "switch",
      title: "打开后，文件列表跟随当前终端所在的目录（仅 Linux 服务器）",
      "aria-checked": String(following),
      onclick: () => {
        following = !following;
        localStorage.setItem("followDirectory", following ? "1" : "0");
        followSwitch.setAttribute("aria-checked", String(following));
        unsupported = "";
        followed = null;
        if (following) followPrompt();
        else follow();
      },
    },
    h("i"),
    "目录跟随",
  );

  // What was last asked for and what it resolved to: a link resolves to
  // another path, and the same request need not be listed twice.
  let followed: { host: string; asked: string; listed: string } | null = null;

  /** Forgets pending lookups and, if following, asks the server after `delay`. */
  function follow(delay?: number) {
    pending.forEach(clearTimeout);
    pending = following && delay !== undefined ? [setTimeout(() => void askServer(), delay)] : [];
  }

  /** The front terminal, when it is one the file list can follow. */
  function followable() {
    const tab = store.terminal;
    if (!following || !tab?.hostId || hostState(tab.hostId).status !== "connected") return null;
    return { ...tab, hostId: tab.hostId };
  }

  async function show(hostId: string, directory: string) {
    setActive(hostId);
    const here = paths.get(hostId);
    if (directory === here || (followed?.host === hostId && followed.asked === directory && followed.listed === here)) {
      return;
    }
    await load(directory);
    followed = { host: hostId, asked: directory, listed: paths.get(hostId) ?? directory };
  }

  /** Goes where the prompt says, or asks the server if that is not enough. */
  function followPrompt() {
    const tab = followable();
    if (!tab) return;
    const said = tab.directory;
    let path = said?.path;
    if (path?.startsWith("~")) {
      // Known for the login user only; `~other` and `su` are left to the server.
      const home = said?.user === hostById(tab.hostId)?.username ? homes.get(tab.hostId) : undefined;
      path = home && (path === "~" || path.startsWith("~/")) ? home + path.slice(1) : undefined;
    }
    if (!path) return follow(0);
    follow();
    void show(tab.hostId, path);
  }

  async function askServer() {
    const tab = followable();
    if (!tab || tab.hostId === unsupported) return;
    try {
      const directory = await api.termCwd(tab.id);
      // The switch or the tab may have changed while the server answered.
      if (directory && following && store.terminal?.id === tab.id) await show(tab.hostId, directory);
    } catch (error) {
      unsupported = tab.hostId;
      log("warn", `目录跟随：${error}`);
    }
  }

  /** Going elsewhere ends a search of where one was. */
  const go = (path: string) => {
    search.abandon();
    void load(path);
  };
  const up = iconButton("up", "上级目录", () => go(parent(pathInput.value)));
  const refresh = iconButton("refresh", "刷新", () => go(pathInput.value));

  const search = createSearch({
    panel: root,
    list,
    target: () => {
      const host = activeConnected();
      const path = host && paths.get(host.id);
      return host && path ? { hostId: host.id, hostName: host.name, path } : null;
    },
    reveal: (match) => void reveal(match),
  });

  /** Lists the directory of a search result and points it out. */
  async function reveal({ path }: SearchMatch) {
    await load(parent(path));
    const name = path.slice(path.lastIndexOf("/") + 1);
    const index = entries.findIndex((entry) => entry.name === name);
    if (index >= rendered) renderUpTo(index + ROWS_AT_ONCE);
    const row = [...list.querySelectorAll<HTMLElement>(".file")].find((element) => element.dataset.name === name);
    if (!row) return;
    row.scrollIntoView({ block: "center" });
    row.focus({ preventScroll: true });
    row.classList.add("found");
  }

  root.append(
    panelHeader("folder", "文件管理器", hostName, search.toggle),
    h("div", { class: "path-bar" }, up, pathInput, refresh),
    search.bar,
    search.scan,
    list,
    h("div", { class: "panel-footer" }, footer, followSwitch, uploadButton),
  );

  const activeConnected = () => {
    const host = hostById(store.activeId);
    return host && hostState(host.id).status === "connected" ? host : null;
  };

  function message(text: string) {
    list.replaceChildren(h("div", { class: "empty" }, text));
  }

  async function load(path: string) {
    const host = activeConnected();
    if (!host) return;
    const current = ++request;
    // A quick answer replaces the list directly, without a flash in between.
    list.classList.add("loading");
    const slow = setTimeout(() => current === request && message("读取中…"), 200);
    try {
      const listing = await api.list(host.id, path);
      if (current !== request) return;
      if (path === "") homes.set(host.id, listing.path);
      paths.set(host.id, listing.path);
      pathInput.value = listing.path;
      entries = listing.entries;
      renderEntries();
    } catch (error) {
      if (current !== request) return;
      entries = [];
      message(String(error));
    } finally {
      clearTimeout(slow);
      if (current === request) list.classList.remove("loading");
    }
  }

  /** How many entries have rows, and of which directory. */
  let rendered = 0;
  let renderedPath = "";

  function renderEntries() {
    const here = paths.get(shownHost ?? "") ?? "";
    // A reload keeps the place scrolled to; another directory starts at the top.
    const again = here === renderedPath;
    renderedPath = here;
    if (!entries.length) {
      rendered = 0;
      return message("空目录");
    }
    rendered = Math.min(entries.length, again ? Math.max(rendered, ROWS_AT_ONCE) : ROWS_AT_ONCE);
    list.replaceChildren(...entries.slice(0, rendered).map(entryRow));
    if (!again) list.scrollTop = 0;
  }

  /** Builds further rows, up to `count` in all. */
  function renderUpTo(count: number) {
    const next = entries.slice(rendered, count);
    rendered += next.length;
    list.append(...next.map(entryRow));
  }

  list.addEventListener(
    "scroll",
    () => {
      const near = list.scrollTop + list.clientHeight > list.scrollHeight - 600;
      // Not while a message stands where the rows were.
      if (near && rendered < entries.length && list.firstElementChild?.classList.contains("file")) {
        renderUpTo(rendered + ROWS_AT_ONCE);
      }
    },
    { passive: true },
  );

  function entryRow(entry: FileEntry) {
    // The listed directory, not the path box: that one may hold unsent typing.
    const path = join(paths.get(shownHost ?? "") ?? "", entry.name);
    const activate = () => void (entry.isDir ? load(path) : edit(path));
    const button = (iconName: IconName, label: string, run: () => void, extra = "") =>
      iconButton(
        iconName,
        label,
        (event) => {
          event.stopPropagation();
          run();
        },
        extra,
      );
    const row = h(
      "div",
      {
        class: `file ${entry.isDir ? "dir" : ""}`,
        tabIndex: 0,
        title: entry.modified ? new Date(entry.modified * 1000).toLocaleString() : "",
        onclick: () => entry.isDir && activate(),
        ondblclick: () => !entry.isDir && activate(),
        onkeydown: (event: KeyboardEvent) => {
          if (event.key === "Enter" && event.target === event.currentTarget) activate();
        },
      },
      icon(entry.isDir ? "folder" : "file"),
      h("span", { class: "name mono" }, entry.name),
      h("span", { class: "muted mono" }, entry.isDir ? "DIR" : formatBytes(entry.size)),
      button("download", `下载 ${entry.name}`, () =>
        void (entry.isDir ? downloadFolder(entry, path) : download(entry, path)),
      ),
      button("trash", `删除 ${entry.name}`, () => void remove(path), "delete"),
    );
    row.dataset.name = entry.name;
    return row;
  }

  async function transfer(
    hostId: string,
    direction: "upload" | "download",
    name: string,
    command: string,
    run: (transferId: string, onProgress: (p: Progress) => void) => Promise<void>,
  ): Promise<boolean> {
    const host = hostById(hostId)!;
    const verb = direction === "upload" ? "上传" : "下载";
    const id = crypto.randomUUID();
    const state: TransferState = { hostId, direction, progress: 0, done: false };
    let sent = false;
    let over = false;
    let dismiss = () => {};
    const dismissed = new Promise<void>((resolve) => (dismiss = resolve));
    const stop = () => {
      if (over || sent) {
        modal.close();
        dismiss();
      } else {
        void api.cancelTransfer(id);
      }
    };
    const modal = dialog(`${verb}文件`, stop, "transfer");
    const heading = (iconName: IconName, text: string) => modal.title.replaceChildren(icon(iconName), text);
    heading(direction, `${verb}文件`);
    const [from, to] = transferRoute(host, direction);
    modal.header.insertBefore(
      h("span", { class: "route mono" }, from, h("b", {}, "→"), to),
      modal.header.lastChild,
    );

    const status = h("p", { class: "mono warn-text" }, `[ SFTP ] ${verb}中 ${name} ...`);
    const fill = h("i");
    const bar = h("div", { class: "progress ticks" }, fill);
    const detail = h("span", { class: "muted mono" });
    const percent = h("span", { class: "mono warn-text" }, "0%");
    const file = h("p", { class: "muted mono current-file", hidden: true });
    const label = h("span", {}, `取消${verb}`);
    const action = h("button", { type: "button", class: "button", onclick: stop }, label, h("kbd", {}, "Esc"));
    modal.body.append(
      h("p", { class: "mono command" }, h("b", {}, "❯"), command.replace(/^❯ /, " ")),
      status,
      bar,
      h("div", { class: "split" }, detail, percent),
      file,
      h("div", { class: "dialog-buttons" }, action),
    );
    action.focus();

    // The bar and the map follow the real progress at a limited speed, so
    // that even an instant transfer is seen travelling.
    const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
    let actual = 0;
    let total = 0;
    let last = performance.now();
    let arrived = () => {};
    const paint = () => {
      fill.style.width = `${state.progress * 100}%`;
      percent.textContent = `${Math.floor(state.progress * 100)}%`;
      detail.textContent = `${formatBytes(state.progress * total)} / ${formatBytes(total)} · ${host.name}`;
    };
    // An interval, not animation frames: those stop while the window is hidden.
    const timer = setInterval(() => {
      const now = performance.now();
      const seconds = (now - last) / 1000;
      last = now;
      const left = actual - state.progress;
      const step = still ? left : Math.min(left, seconds / 1.4, Math.max(left * seconds * 8, seconds * 0.15));
      state.progress += Math.max(0, step);
      paint();
      if (state.progress >= 1) arrived();
    }, 33);

    store.transfer = state;
    emit("status");
    try {
      await run(id, (progress) => {
        total = progress.total;
        actual = total ? Math.min(1, progress.done / total) : 1;
        if (progress.files !== undefined) {
          heading(direction, `${verb}文件夹`);
          file.hidden = false;
          file.textContent = `${progress.filesDone} / ${progress.files} 个文件${progress.current ? ` · ${progress.current}` : ""}`;
        }
      });
      sent = true;
      actual = 1;
      await Promise.race([new Promise<void>((resolve) => (arrived = resolve)), dismissed]);
      state.progress = 1;
      state.done = true;
      paint();
      emit("status");
      log("ok", `${name} ${verb}完成`);
      heading("check", `${verb}成功`);
      status.textContent = `[ SFTP ] 已${verb} ${name}`;
      status.className = "mono ok-text";
      percent.className = "mono ok-text";
      detail.textContent = `传输完成 · ${host.name}`;
      bar.classList.add("complete");
      label.textContent = "关闭";
      over = true;
      await Promise.race([new Promise((resolve) => setTimeout(resolve, 1500)), dismissed]);
      modal.close();
      return true;
    } catch (error) {
      over = true;
      const cancelled = String(error) === "已取消";
      log(cancelled ? "info" : "error", `${name} ${verb}${cancelled ? "已取消" : "失败"}`);
      if (cancelled) {
        modal.close();
      } else {
        modal.title.textContent = `${verb}失败`;
        status.textContent = String(error);
        status.className = "mono error-text";
        bar.classList.add("failed");
        label.textContent = "关闭";
      }
      return false;
    } finally {
      clearInterval(timer);
      store.transfer = null;
      emit("status");
    }
  }

  async function edit(path: string) {
    const host = activeConnected();
    const directory = host && paths.get(host.id);
    if (!host || !directory || store.transfer) return;
    const { openEditor } = await import("./editor");
    await openEditor({
      hostId: host.id,
      hostName: host.name,
      path,
      onSaved: () => {
        if (shownHost === host.id && paths.get(host.id) === directory) void load(directory);
      },
    });
  }

  async function download(entry: FileEntry, remote: string) {
    const host = activeConnected();
    if (!host || store.transfer) return;
    // The native dialog asks before replacing an existing file.
    const local = await save({ title: "保存到", defaultPath: entry.name });
    if (!local) return;
    await transfer(host.id, "download", entry.name, `❯ get ${remote}`, (id, onProgress) =>
      api.download(host.id, id, remote, local, onProgress),
    );
  }

  async function downloadFolder(entry: FileEntry, remote: string) {
    const host = activeConnected();
    if (!host || store.transfer) return;
    // The name comes from the server and becomes part of a local path.
    if (/^\.\.?$|[/\\]/.test(entry.name)) return alertDialog("无法下载", "文件夹名称异常");
    let local: string;
    try {
      const destination = await open({ title: "选择保存到哪个文件夹", multiple: false, directory: true });
      if (!destination) return;
      local = join(destination, entry.name);
      if (
        (await api.localExists(local)) &&
        !(await confirmDialog("合并到本地文件夹", `${local} 已存在。同名文件会被覆盖，其他文件保留。`, "覆盖"))
      ) {
        return;
      }
    } catch (error) {
      return alertDialog("下载失败", String(error));
    }
    await transfer(host.id, "download", entry.name, `❯ get -r ${remote}`, async (id, onProgress) => {
      const { files, skipped } = await api.downloadFolder(host.id, id, remote, local, onProgress);
      log("info", `${entry.name}：共 ${files} 个文件${skipped ? `，跳过 ${skipped} 项（文件夹链接、特殊文件或重名）` : ""}`);
    });
  }

  /** A dialog for a step on the server that can be stopped. */
  function working(title: string, text: string) {
    const id = crypto.randomUUID();
    const stop = () => void api.cancelTransfer(id);
    const modal = dialog(title, stop);
    const detail = h("p", { class: "muted mono current-file" });
    modal.body.append(
      h("p", { class: "path-text" }, text),
      h("div", { class: "progress indeterminate" }, h("i")),
      detail,
      h("div", { class: "dialog-buttons" }, h("button", { type: "button", class: "button", onclick: stop }, "停止")),
    );
    return { id, detail, close: () => modal.close() };
  }

  /** Deletes on the server, after showing exactly what would go. */
  async function remove(path: string) {
    const host = activeConnected();
    const directory = host && paths.get(host.id);
    if (!host || !directory || store.transfer) return;

    let contents;
    const counting = working("删除", `正在查看 ${path} …`);
    try {
      contents = await api.inspect(host.id, counting.id, path);
    } catch (error) {
      counting.close();
      if (String(error) !== "已取消") alertDialog("无法删除", String(error));
      return;
    }
    counting.close();

    const what = {
      folder: `文件夹 ${path}\n其中的 ${contents.files} 个文件和 ${contents.folders} 个子文件夹会一起删除。`,
      file: `文件 ${path}`,
      link: `软链接 ${path}\n只删除链接本身，它指向的内容不受影响。`,
      other: `特殊文件 ${path}`,
    }[contents.kind];
    const message = `主机：${host.name}\n${what}\n此操作无法撤销。`;
    if (!(await confirmDialog("删除服务器上的内容", message, "删除"))) return;

    const deleting = working("正在删除", path);
    try {
      await api.remove(host.id, deleting.id, path, ({ filesDone, files }) => {
        deleting.detail.textContent = `${filesDone} / ${files} 项`;
      });
      deleting.close();
      log("ok", `${host.name} 已删除 ${path}`);
    } catch (error) {
      deleting.close();
      const cancelled = String(error) === "已取消";
      log(cancelled ? "warn" : "error", `${host.name} ${cancelled ? "删除已停止，部分内容可能已删除" : "删除失败"}：${path}`);
      if (!cancelled) alertDialog("删除失败", String(error));
    }
    // Reloaded in every case: part of a folder may be gone.
    if (shownHost === host.id && paths.get(host.id) === directory) await load(directory);
  }

  /** Asks for a local file or folder; `folder` is unset where one panel does both. */
  async function choose(folder?: boolean) {
    if (folder === undefined) return api.pickUpload();
    const path = await open({ multiple: false, directory: folder });
    return path ? { path, isDir: folder } : null;
  }

  /** Sends a local file or folder into the shown directory. */
  async function upload(folder?: boolean) {
    const host = activeConnected();
    if (!host || store.transfer) return;
    const directory = paths.get(host.id);
    if (!directory) return;

    let local: string, isDir: boolean, name: string, remote: string;
    try {
      const chosen = await choose(folder);
      if (!chosen) return;
      ({ path: local, isDir } = chosen);
      name = local.replace(/[/\\]+$/, "").split(/[/\\]/).pop()!;
      remote = join(directory, name);
      if (await api.exists(host.id, remote)) {
        const title = isDir ? "合并到远程文件夹" : "覆盖远程文件";
        const message = isDir
          ? `${remote} 已存在。同名文件会被覆盖，服务器上的其他文件保留。`
          : `${remote} 已存在，要覆盖吗？`;
        if (!(await confirmDialog(title, message, "覆盖"))) return;
      }
    } catch (error) {
      return alertDialog("上传失败", String(error));
    }

    const command = `❯ put ${isDir ? "-r " : ""}${name} ${directory}/`;
    const done = await transfer(host.id, "upload", name, command, async (id, onProgress) => {
      if (!isDir) return api.upload(host.id, id, local, remote, onProgress);
      const { files, skipped } = await api.uploadFolder(host.id, id, local, remote, onProgress);
      log("info", `${name}：共 ${files} 个文件${skipped ? `，跳过 ${skipped} 项（文件夹链接或特殊文件）` : ""}`);
    });
    // A folder is reloaded even after a failure: the files already sent are there.
    if ((done || isDir) && shownHost === host.id && paths.get(host.id) === directory) await load(directory);
  }

  function sync() {
    const host = activeConnected();
    const id = host?.id ?? null;
    hostName.textContent = hostById(store.activeId)?.name ?? "";
    footer.textContent = host ? `● SFTP · ${host.address}` : "○ 未连接";
    for (const control of [pathInput, up, refresh, uploadButton]) control.disabled = !host;
    if (id === shownHost && (id || list.childElementCount)) return;
    search.reset(!!id);
    shownHost = id;
    request++;
    entries = [];
    if (!id) {
      paths.delete(store.activeId ?? "");
      pathInput.value = "";
      message("连接主机后可浏览文件");
    } else {
      void load(paths.get(id) ?? "");
    }
  }

  on(["active", "status", "hosts"], sync);
  // A new shell needs a moment before it shows up on the server.
  on(["terminal"], () => (store.terminal?.directory ? followPrompt() : follow(400)));
  // Normally answered by one of the two below; this is for slow commands.
  on(["enter"], () => follow(1200));
  on(["directory"], followPrompt);
  on(["output"], () => follow(0));
}
