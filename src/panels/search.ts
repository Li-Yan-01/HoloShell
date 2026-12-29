// Searching below the shown directory: the bar, the names rolling past while
// the server is looked through, and the card with what was found.

import { api, type Found, type SearchMatch, type SearchSummary } from "../api";
import { h, icon, iconButton } from "../dom";

/** Rows of the rolling list: the one being looked at and two on each side. */
const AROUND = 2;
/** The names go on rolling this long, behind results already shown. */
const ROLL_FOR = 700;
/** One name per beat, at rest in the middle for part of it. */
const STEP = 100;
const SLIDE = 55;

export interface Target {
  hostId: string;
  hostName: string;
  path: string;
}

interface Results {
  target: Target;
  query: string;
  matches: SearchMatch[];
  /** Set once the server has finished. */
  summary: SearchSummary | null;
  /** What it is still doing, shown under the matches. */
  searching: string | null;
  error?: string;
}

const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);

/** `text` with every occurrence of `query` marked. */
function marked(text: string, query: string): (string | HTMLElement)[] {
  const lower = text.toLowerCase();
  const needle = query.toLowerCase();
  const parts: (string | HTMLElement)[] = [];
  let from = 0;
  for (let at = lower.indexOf(needle); needle && at >= 0; at = lower.indexOf(needle, from)) {
    parts.push(text.slice(from, at), h("mark", {}, text.slice(at, at + needle.length)));
    from = at + needle.length;
  }
  parts.push(text.slice(from));
  return parts;
}

export function createSearch(options: {
  /** The panel the card of results is placed next to. */
  panel: HTMLElement;
  /** The directory listing, which gives way to the scan. */
  list: HTMLElement;
  target: () => Target | null;
  /** Goes to a result in the listing. */
  reveal: (match: SearchMatch) => void;
}) {
  const still = matchMedia("(prefers-reduced-motion: reduce)");

  const input = h("input", {
    class: "mono",
    "aria-label": "查找内容",
    spellcheck: false,
    autocomplete: "off",
  });
  const clear = iconButton("close", "清空", () => {
    input.value = "";
    clear.hidden = true;
    input.focus();
  });
  clear.hidden = true;
  /** A box that stays as it was left. */
  const option = (key: string) => {
    const box = h("input", { type: "checkbox" });
    box.checked = localStorage.getItem(key) === "1";
    box.onchange = () => localStorage.setItem(key, box.checked ? "1" : "0");
    return box;
  };
  const recursive = option("searchSubfolders");
  const content = option("searchContent");
  const placeholder = () => (input.placeholder = content.checked ? "文件名或内容" : "文件名");
  placeholder();
  content.addEventListener("change", placeholder);
  const action = h("button", { type: "submit", class: "search-action" }, "查找");
  const bar = h(
    "form",
    { class: "search-bar", hidden: true },
    icon("search"),
    input,
    clear,
    h("label", { title: "包含子目录" }, recursive, "子目录"),
    h("label", { title: "同时查找文件里的内容（慢很多）" }, content, "内容"),
    action,
  );

  const rows = h("div", { class: "scan-rows mono" });
  const count = h("span", { class: "muted mono" });
  const stage = h("span", {}, "扫描中");
  const scan = h(
    "div",
    { class: "scan", hidden: true },
    h("div", { class: "scan-window" }, h("div", { class: "scan-line" }), rows),
    h(
      "div",
      { class: "scan-status" },
      icon("activity"),
      stage,
      h("div", { class: "scan-bar" }, h("i")),
      count,
    ),
  );

  let card: HTMLElement | null = null;
  /** The search in progress; anything from an older one is dropped. */
  let running: { id: string; hostId: string } | null = null;
  let timer: ReturnType<typeof setInterval> | undefined;
  let hiding: ReturnType<typeof setTimeout> | undefined;

  function removeCard() {
    card?.remove();
    card = null;
  }

  /** Closing the results also ends a search still adding to them. */
  function closeCard() {
    if (running) abandon();
    else removeCard();
  }

  function hideScan() {
    clearInterval(timer);
    clearTimeout(hiding);
    scan.hidden = true;
    options.list.hidden = false;
  }

  /** The server has answered; the button is ready for the next search. */
  function settle() {
    running = null;
    action.textContent = "查找";
    action.classList.remove("stop");
  }

  /** Stops a search and forgets it, along with what it found. */
  function abandon() {
    if (running) void api.cancelTransfer(running.id);
    settle();
    hideScan();
    removeCard();
  }

  async function start() {
    const target = options.target();
    const query = input.value.trim();
    if (!target || !query) return input.focus();
    abandon();
    const current = { id: crypto.randomUUID(), hostId: target.hostId };
    running = current;

    const results: Results = { target, query, matches: [], summary: null, searching: null };
    // Some of what has been looked at, in order.
    const items: Found[] = [];
    let scanned = 0;
    let at = 0;

    const row = (index: number) => {
      const item = items[((index % items.length) + items.length) % items.length];
      const name = baseName(item.path);
      return h(
        "div",
        { class: "scan-row" },
        h("span", { class: "muted" }, String(item.number).padStart(2, "0")),
        icon(item.isDir ? "folder" : "file"),
        h("span", { class: "name" }, ...marked(name, query)),
        h("span", { class: "muted" }, item.isDir ? "DIR" : "FILE"),
      );
    };
    const tick = () => {
      count.textContent = `${scanned} 项`;
      if (!items.length || still.matches) return;
      // Skips ahead when the server is faster than the eye; a short list
      // simply goes round again.
      const behind = items.length - at;
      at = (at + (behind > 30 ? Math.ceil(behind / 20) : 1)) % items.length;
      rows.replaceChildren(...Array.from({ length: AROUND * 2 + 1 }, (_, i) => row(at - AROUND + i)));
      rows.animate([{ transform: "translateY(27px)" }, { transform: "none" }], { duration: SLIDE, easing: "ease-out" });
    };

    rows.replaceChildren();
    count.textContent = "";
    stage.textContent = "扫描中";
    options.list.hidden = true;
    scan.hidden = false;
    action.textContent = "停止";
    action.classList.add("stop");
    timer = setInterval(tick, STEP);
    const started = performance.now();

    try {
      const { id } = current;
      const flags = [recursive.checked, content.checked] as const;
      results.summary = await api.search(target.hostId, id, target.path, query, ...flags, (update) => {
        if (running !== current) return;
        scanned = update.scanned;
        items.push(...update.seen);
        // Only the recent ones are ever shown.
        if (items.length > 400) {
          const dropped = items.length - 200;
          items.splice(0, dropped);
          at = Math.max(0, at - dropped);
        }
        results.matches.push(...update.matches);
        // Matches are shown as they come, not when the whole search is over.
        const reading = update.namesDone && content.checked;
        if (reading) stage.textContent = "查内容中";
        const searching = reading ? "正在查内容…" : results.matches.length ? "正在查找…" : null;
        if (update.matches.length || searching !== results.searching) {
          results.searching = searching;
          showCard(results);
        }
      });
    } catch (error) {
      if (running !== current) return;
      results.error = String(error);
    }
    if (running !== current) return;
    settle();
    results.searching = null;
    showCard(results);
    // Nothing waits for this: the results are on screen already.
    const left = still.matches || results.summary?.stopped ? 0 : ROLL_FOR - (performance.now() - started);
    hiding = setTimeout(hideScan, Math.max(0, left));
  }

  /** Puts up the card of results, or brings the one shown up to date. */
  function showCard({ target, query, matches, summary, searching, error }: Results) {
    const prefix = target.path.replace(/\/?$/, "/");
    const relative = (path: string) => (path.startsWith(prefix) ? path.slice(prefix.length) : path);
    const open = (match: SearchMatch) => {
      abandon();
      options.reveal(match);
    };
    const notes = [
      summary?.truncated && "查找提前结束（结果过多或超时），请缩小范围",
      summary?.unreadable && "部分目录没有读取权限",
    ].filter(Boolean);
    const scrolled = card?.querySelector(".search-matches")?.scrollTop ?? 0;
    const shown = card;
    card ??= h("div", { class: "search-results", role: "dialog", "aria-label": "查找结果" });
    const list = h(
      "div",
      { class: "search-matches" },
      error
        ? h("p", { class: "error-text" }, error)
        : matches.length === 0 && !searching && h("p", { class: "muted" }, "没有匹配的文件"),
      ...matches.map((match) =>
        h(
          "button",
          { type: "button", class: "search-match mono", title: match.path, onclick: () => open(match) },
          icon(match.isDir ? "folder" : "file"),
          h("span", { class: "name" }, ...marked(relative(match.path), query)),
          h("span", { class: "muted" }, match.content ? "内容" : "文件名"),
          icon("open"),
        ),
      ),
    );
    card.replaceChildren(
      h(
        "header",
        {},
        icon("search"),
        h("strong", {}, "查找结果"),
        h("span", { class: "muted mono" }, target.hostName),
        iconButton("close", "关闭查找结果", closeCard),
      ),
      h(
        "div",
        { class: "search-query mono" },
        icon("target"),
        h("span", { class: "name" }, query),
        !error && h("span", { class: "ok-text" }, `${matches.length} 项匹配`),
        h("span", { class: "muted path" }, target.path),
      ),
      list,
      ...notes.map((note) => h("p", { class: "search-note warn-text" }, String(note))),
    );
    if (searching || summary) {
      card.append(
        h(
          "footer",
          {},
          icon(searching ? "activity" : "check"),
          h("span", {}, searching ?? (summary!.stopped ? "已停止" : "扫描完成")),
          summary && h("span", { class: "muted mono" }, `已扫描 ${summary.scanned} 项`),
        ),
      );
    }
    if (!shown) document.body.append(card);
    list.scrollTop = scrolled;
    place();
  }

  /** Beside the panel, over its neighbour, as far as the window allows. */
  function place() {
    if (!card) return;
    const panel = options.panel.getBoundingClientRect();
    const width = card.offsetWidth;
    const left = panel.left - width - 8;
    card.style.left = `${left >= 8 ? left : Math.max(8, Math.min(panel.left, innerWidth - width - 8))}px`;
    card.style.top = `${panel.top}px`;
    card.style.maxHeight = `${Math.max(240, innerHeight - panel.top - 40)}px`;
  }
  addEventListener("resize", place);

  bar.onsubmit = (event) => {
    event.preventDefault();
    // Stopping keeps what was found: the search then answers as usual.
    if (running) void api.cancelTransfer(running.id);
    else void start();
  };
  input.oninput = () => (clear.hidden = !input.value);
  input.onkeydown = (event) => {
    // Enter while composing Chinese only picks the word.
    if (event.key === "Enter" && (event.isComposing || running)) event.preventDefault();
  };
  // Before the map's own handler, so that one press closes one thing.
  addEventListener(
    "keydown",
    (event) => {
      if (event.key !== "Escape" || event.isComposing) return;
      const focus = document.activeElement;
      if (card && (focus === document.body || focus === input || card.contains(focus))) closeCard();
      else if (focus === input) toggle.click();
      else return;
      event.stopImmediatePropagation();
    },
    true,
  );

  const toggle = iconButton("search", "查找文件", () => {
    bar.hidden = !bar.hidden;
    toggle.classList.toggle("active", !bar.hidden);
    if (bar.hidden) abandon();
    else input.focus();
  });

  return {
    toggle,
    bar,
    scan,
    abandon,
    /** Called when the shown host changes. */
    reset(connected: boolean) {
      abandon();
      toggle.disabled = !connected;
      if (!connected) {
        bar.hidden = true;
        toggle.classList.remove("active");
      }
    },
  };
}
