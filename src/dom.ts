// Small DOM helpers. Text is always inserted as text nodes, never as HTML:
// file names, process names and host names come from remote machines.

type Child = Node | string | number | null | undefined | false;

type Props = {
  class?: string;
  title?: string;
  [key: string]: unknown;
};

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Props = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null) continue;
    if (key.startsWith("on") && typeof value === "function") {
      element.addEventListener(key.slice(2), value as EventListener);
    } else if (key === "class") {
      element.className = String(value);
    } else if (key in element) {
      (element as unknown as Record<string, unknown>)[key] = value;
    } else {
      element.setAttribute(key, String(value));
    }
  }
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    element.append(typeof child === "number" ? String(child) : child);
  }
  return element;
}

const ICONS = {
  plus: "M12 5v14M5 12h14",
  minus: "M5 12h14",
  close: "M6 6l12 12M18 6L6 18",
  search: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM20 20l-4-4",
  link: "M10 14a4 4 0 0 0 6 0l3-3a4 4 0 0 0-6-6l-1 1M14 10a4 4 0 0 0-6 0l-3 3a4 4 0 0 0 6 6l1-1",
  power: "M12 4v8M7 7a7 7 0 1 0 10 0",
  edit: "M4 20h4L19 9l-4-4L4 16zM14 6l4 4",
  trash: "M5 7h14M9 7V5h6v2M7 7l1 13h8l1-13",
  server: "M4 5h16v6H4zM4 13h16v6H4zM7 8h.01M7 16h.01",
  folder: "M3 6h6l2 2h10v11H3z",
  file: "M6 3h8l4 4v14H6zM14 3v4h4",
  up: "M19 12H5M11 6l-6 6 6 6",
  refresh: "M20 11a8 8 0 1 0-2 6M20 4v7h-7",
  download: "M12 4v11M7 11l5 5 5-5M5 20h14",
  upload: "M12 16V5M7 9l5-5 5 5M5 20h14",
  expand: "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5",
  shrink: "M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5",
  target: "M12 7a5 5 0 1 0 0 10 5 5 0 0 0 0-10zM12 2v3M12 19v3M2 12h3M19 12h3",
  globe: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
  cpu: "M7 7h10v10H7zM10 3v4M14 3v4M10 17v4M14 17v4M3 10h4M3 14h4M17 10h4M17 14h4",
  memory: "M3 8h18v9H3zM7 17v2M12 17v2M17 17v2M7 11v3M12 11v3M17 11v3",
  network: "M9 3h6v5H9zM3 16h6v5H3zM15 16h6v5h-6zM12 8v4M6 16v-4h12v4",
  disk: "M4 13h16v6H4zM4 13l3-8h10l3 8M8 16h.01",
  list: "M4 5h16v11H4zM8 20h8M12 16v4",
  activity: "M3 12h4l3-8 4 16 3-8h4",
  terminal: "M5 7l5 5-5 5M12 17h7",
  monitor: "M4 5h16v11H4zM9 20h6M12 16v4",
  check: "M5 12l5 5 9-10",
  open: "M14 4h6v6M20 4l-8 8M18 14v6H4V6h6",
  sidebar: "M4 5h16v14H4zM15 5v14",
  "sidebar-left": "M4 5h16v14H4zM9 5v14",
  update: "M7.5 17.5a4.5 4.5 0 0 1-.6-8.96A5.5 5.5 0 0 1 17.4 9.6a4 4 0 0 1-.4 7.9M12 12v8M9 17l3 3 3-3",
  agent:
    "M9 3v2M15 3v2M9 19v2M15 19v2M3 9h2M3 15h2M19 9h2M19 15h2M7 5h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2zM9.5 9.5h5v5h-5z",
  share: "M18 8a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM6 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM18 22a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM8.6 13.5l6.8 4M15.4 6.5l-6.8 4",
};

export type IconName = keyof typeof ICONS;

export function icon(name: IconName): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", ICONS[name]);
  svg.append(path);
  return svg;
}

export function iconButton(
  name: IconName,
  label: string,
  onclick: (event: MouseEvent) => void,
  extra = "",
): HTMLButtonElement {
  return h(
    "button",
    {
      type: "button",
      class: `icon-button ${extra}`,
      title: label,
      "aria-label": label,
      onclick,
    },
    icon(name),
  );
}

export function panelHeader(
  iconName: IconName,
  title: string,
  ...actions: Child[]
): HTMLElement {
  return h(
    "div",
    { class: "panel-header" },
    icon(iconName),
    h("h2", {}, title),
    h("div", { class: "actions" }, ...actions),
  );
}

export function formatBytes(bytes: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${unit === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

/** A small menu next to `anchor`, closed by the next click anywhere. */
export function popupMenu(
  anchor: HTMLElement,
  items: { label: string; run: () => void }[],
  placement: "below" | "above" = "below",
) {
  document.querySelector(".menu")?.remove();
  const menu = h(
    "div",
    { class: "menu" },
    ...items.map(({ label, run }) => h("button", { type: "button", onclick: run }, label)),
  );
  const box = anchor.getBoundingClientRect();
  if (placement === "below") {
    menu.style.left = `${box.left}px`;
    menu.style.top = `${box.bottom + 4}px`;
  } else {
    menu.style.right = `${window.innerWidth - box.right}px`;
    menu.style.bottom = `${window.innerHeight - box.top + 4}px`;
  }
  document.body.append(menu);
  setTimeout(() => window.addEventListener("click", () => menu.remove(), { once: true }));
}

/** Puts `text` on the clipboard; throws where the system does not let it. */
export async function copyText(text: string) {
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
