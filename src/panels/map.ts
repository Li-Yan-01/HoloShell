// The network map: a dot-matrix world drawn on a canvas, flat or as a globe,
// with animated links from this computer to connected hosts.

import { listen } from "@tauri-apps/api/event";
import { geoDistance, geoGraticule10, geoInterpolate, geoOrthographic, geoPath } from "d3-geo";
import type { Location } from "../api";
import { hostLocation, localCity, transferRoute } from "../location";
import { hostForm } from "../dialogs";
import { h, icon, iconButton, panelHeader } from "../dom";
import { connectedHosts, hostById, hostState, on, setActive, store, type TransferState } from "../store";
import { ROWS, STEP } from "../land-dots";
import { createGlobe, type Globe } from "./globe";
import { connectAndOpen } from "./terminals";

const COLORS = {
  accent: "#6ee7b7",
  local: "#7dd3fc",
  connecting: "#fbbf24",
  failed: "#f87171",
  idle: "#7b8f99",
  download: "#60a5fa",
  upload: "#fbbf24",
};

type LonLat = [number, number];

/** The points of the grid that are on land. */
function landDots(): LonLat[] {
  return ROWS.flatMap((row, y) =>
    [...row].flatMap((digit, x) => {
      const bits = parseInt(digit, 16);
      return [8, 4, 2, 1].flatMap((bit, i): LonLat[] =>
        bits & bit ? [[-180 + STEP / 2 + (x * 4 + i) * STEP, 90 - STEP / 2 - y * STEP]] : [],
      );
    }),
  );
}

/**
 * Pixels per CSS pixel for the map's two canvases. Their buffers grow with the
 * square of it, and an enlarged map at 2 takes some 20 MB more than at these.
 * The panel-sized map costs next to nothing, so it keeps the screen's own.
 */
function sharpness(width: number, height: number) {
  const screen = window.devicePixelRatio || 1;
  const large = width * height > 400_000;
  // Lines and labels keep more detail than the land dots behind them.
  return large ? { map: Math.min(screen, 1.5), land: 1 } : { map: screen, land: screen };
}

/** Left alone, the globe turns: degrees a second, a full turn in two minutes. */
const SPIN = 3;
/** While it does, a frame is due when the surface has moved this many pixels. */
const SPIN_STEP = 1.2;
/** And while the dashes of a link that is being made march along it. */
const MARCH_FRAME = 33;

/** A light takes this long to travel a link, in milliseconds. */
const LIGHT_TIME = 2400;
/** Its width. */
const LIGHT = 4.8;
/** The number of straight pieces its way is made of. */
const LIGHT_STEPS = 40;
/** It comes out of one end of the link and goes out in the other. */
const lightOpacity = (t: number) => Math.max(0, Math.min(1, t / 0.05, (1 - t) / 0.05));
/** How long it then holds still after being moved or turned to a host. */
const REST = 4000;

const wrap = (degrees: number) => ((((degrees + 180) % 360) + 360) % 360) - 180;
const RAD = Math.PI / 180;

export function mountMap(root: HTMLElement) {
  const dots = landDots().map(([lon, lat]) => ({
    lon,
    lat,
    sinLat: Math.sin(lat * RAD),
    cosLat: Math.cos(lat * RAD),
    sinLon: Math.sin(lon * RAD),
    cosLon: Math.cos(lon * RAD),
  }));
  const canvas = h("canvas", { "aria-label": "网络地图" });
  const context = canvas.getContext("2d")!;
  const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");

  // Each size keeps the form chosen for it. The app opens on the large flat
  // world map; the small panel beside the terminal starts as a globe, which
  // shows every link in the room it has.
  const forms = { large: false, small: true };
  let globe = forms.large;
  let zoom = 1;
  const view = { lon: localCity().lon, lat: 15 };
  let goal: { lon: number; lat: number } | null = null;
  let lockStarted = 0;
  let restUntil = 0;
  const rest = () => (restUntil = performance.now() + REST);
  /** The pointer is on a host: its marker stays put to be clicked. */
  let pointed = false;
  // Set by anything that changes the picture; animations redraw regardless.
  let dirty = true;
  /** What the next frame is waiting for, if one is on its way. */
  let waiting: { timer?: ReturnType<typeof setTimeout> } | null = null;
  /** Asks for a frame, at once or so that it is drawn `after` milliseconds from this one. */
  function next(after = 0) {
    if (waiting) {
      if (after > 0 || waiting.timer === undefined) return;
      // Something changed while a later frame was waiting.
      clearTimeout(waiting.timer);
    }
    const request = () => {
      waiting = {};
      requestAnimationFrame(frame);
    };
    // A frame comes within 16 ms of being asked for: 8 on average.
    if (after > 20) waiting = { timer: setTimeout(request, after - 8) };
    else request();
  }
  const invalidate = () => {
    dirty = true;
    next();
  };
  type Box = { left: number; top: number; width: number };
  let markers: { x: number; y: number; hostId: string; label?: Box }[] = [];
  let size = { width: 0, height: 0 };

  const modeButton = h(
    "button",
    {
      type: "button",
      class: "icon-button text",
      title: "切换平面图和地球",
      onclick: () => {
        globe = !globe;
        forms[root.classList.contains("expanded") ? "large" : "small"] = globe;
        modeButton.textContent = globe ? "2D" : "3D";
        focusActive();
      },
    },
    "3D",
  );
  const sizeButton = iconButton("expand", "放大地图", () => expand());
  const expand = (expanded = !root.classList.contains("expanded")) => {
    root.classList.toggle("expanded", expanded);
    if (globe !== forms[expanded ? "large" : "small"]) {
      globe = !globe;
      modeButton.textContent = globe ? "2D" : "3D";
      focusActive();
    }
    // The button shows what a click will do.
    const label = expanded ? "还原地图" : "放大地图";
    sizeButton.title = label;
    sizeButton.setAttribute("aria-label", label);
    sizeButton.replaceChildren(icon(expanded ? "shrink" : "expand"));
  };
  const banner = h("div", { class: "map-transfer mono", hidden: true });
  // Under the small map: the links that are up, the selected one first.
  const links = h("div", { class: "map-links mono", hidden: true });
  function listLinks() {
    const here = localCity().code;
    const rows = connectedHosts()
      .sort((a, b) => Number(b.id === store.activeId) - Number(a.id === store.activeId))
      .slice(0, 3)
      .map((host) => {
        const place = hostLocation(host);
        // A city outside the table has its name for a code.
        const there = !place || place.code === here ? host.name : place.code === place.name ? place.name : `${place.code} ${place.name}`;
        const latency = hostState(host.id).latencyMs;
        return h(
          "div",
          { class: host.id === store.activeId ? "active" : "" },
          h("span", {}, `${here} → ${there}`),
          h("span", { class: "accent" }, latency === undefined ? "" : `${latency} ms`),
        );
      });
    links.replaceChildren(...rows);
    links.hidden = rows.length === 0;
  }
  on(["hosts", "status", "latency", "active", "local"], listLinks);
  root.append(
    panelHeader(
      "globe",
      "世界地图",
      h(
        "button",
        { type: "button", class: "button small primary add-connection", onclick: () => hostForm() },
        icon("plus"),
        "添加连接",
      ),
      modeButton,
      sizeButton,
    ),
    h(
      "div",
      { class: "map-body" },
      canvas,
      banner,
      h(
        "div",
        { class: "map-controls" },
        iconButton("plus", "放大", () => (zoom = Math.min(6, zoom * 1.3))),
        iconButton("minus", "缩小", () => (zoom = Math.max(0.8, zoom / 1.3))),
        iconButton("target", "回到当前连接", () => {
          zoom = 1;
          focusActive();
        }),
      ),
      h(
        "div",
        { class: "legend" },
        h("span", { class: "local" }, "本机"),
        h("span", { class: "ok" }, "已连接"),
        h("span", { class: "idle" }, "未连接"),
        h("span", { class: "failed" }, "失败"),
      ),
    ),
    links,
  );
  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") expand(false);
  });

  /** Turns the view towards the link between this computer and the active host. */
  function focusActive() {
    const local = localCity();
    const active = hostById(store.activeId);
    const target = active && hostLocation(active);
    if (!globe) {
      goal = { lon: target ? local.lon + wrap(target.lon - local.lon) / 2 : local.lon, lat: 15 };
    } else if (target) {
      const [lon, lat] = geoInterpolate([local.lon, local.lat], [target.lon, target.lat])(0.5);
      goal = { lon, lat: Math.max(-35, Math.min(45, lat)) };
    } else {
      goal = { lon: local.lon, lat: 15 };
    }
    lockStarted = performance.now();
    invalidate();
  }
  on(["active", "local"], focusActive);
  let lastStatuses = "";
  on(["status"], () => {
    const statuses = store.hosts.map((host) => hostState(host.id).status).join();
    if (statuses !== lastStatuses) focusActive();
    lastStatuses = statuses;
  });

  /** The host whose label is at a point, else the one with the nearest dot. */
  function hostAt(x: number, y: number) {
    const labelled = markers.find(
      ({ label: box }) => box && x >= box.left && x <= box.left + box.width && y >= box.top && y <= box.top + 17,
    );
    if (labelled) return labelled.hostId;
    const distance = (m: { x: number; y: number }) => Math.hypot(m.x - x, m.y - y);
    return [...markers].sort((a, b) => distance(a) - distance(b)).find((m) => distance(m) < 12)?.hostId;
  }

  // Selecting a host turns the map, so by the second click of a double click
  // the marker has moved. The host is remembered from the first one.
  let picked: { hostId: string; x: number; y: number; time: number } | null = null;

  let expandedBefore: boolean | null = null;
  on(["status"], () => {
    const transfer = store.transfer;
    if (transfer && expandedBefore === null) {
      expandedBefore = root.classList.contains("expanded");
      expand(true);
      focusActive();
    } else if (!transfer && expandedBefore !== null) {
      expand(expandedBefore);
      expandedBefore = null;
    }
    const host = transfer && hostById(transfer.hostId);
    banner.hidden = !host;
    if (!transfer || !host) return;
    const [from, to] = transferRoute(host, transfer.direction);
    const verb = transfer.direction === "upload" ? "上传" : "下载";
    banner.textContent = `${verb}${transfer.done ? "完成" : ""}  ${from} → ${to}`;
    banner.className = `map-transfer mono ${transfer.done ? "done" : transfer.direction}`;
  });

  let drag: { x: number; y: number; moved: boolean } | null = null;
  canvas.addEventListener("pointerdown", (event) => {
    drag = { x: event.clientX, y: event.clientY, moved: false };
    next();
    canvas.setPointerCapture(event.pointerId);
  });
  canvas.addEventListener("pointermove", (event) => {
    if (!drag) {
      const over = hostAt(event.offsetX, event.offsetY) !== undefined;
      if (over === pointed) return;
      pointed = over;
      canvas.style.cursor = pointed ? "pointer" : "";
      next();
      return;
    }
    const dx = event.clientX - drag.x;
    const dy = event.clientY - drag.y;
    if (!drag.moved && Math.hypot(dx, dy) < 3) return;
    const speed = globe ? 0.35 / zoom : 360 / (size.width * zoom);
    view.lon = wrap(view.lon - dx * speed);
    view.lat = Math.max(-60, Math.min(70, view.lat + dy * speed));
    drag = { x: event.clientX, y: event.clientY, moved: true };
    goal = null;
    rest();
    invalidate();
  });
  canvas.addEventListener("pointerleave", () => {
    pointed = false;
    next();
  });
  canvas.addEventListener("pointerup", (event) => {
    if (drag && !drag.moved) {
      const { offsetX: x, offsetY: y, timeStamp: time } = event;
      const secondClick = picked && time - picked.time < 500 && Math.hypot(picked.x - x, picked.y - y) < 6;
      if (!secondClick) {
        const hostId = hostAt(x, y);
        picked = hostId ? { hostId, x, y, time } : null;
        if (hostId) setActive(hostId);
      }
    }
    if (drag?.moved) rest();
    drag = null;
  });
  canvas.addEventListener("dblclick", async (event) => {
    if (!picked || Math.hypot(picked.x - event.offsetX, picked.y - event.offsetY) >= 6) return;
    const host = hostById(picked.hostId);
    // An enlarged map would cover the new terminal.
    if (host && (await connectAndOpen(host))) expand(false);
  });
  canvas.addEventListener(
    "wheel",
    (event) => {
      event.preventDefault();
      zoom = Math.max(0.8, Math.min(6, zoom * Math.exp(-event.deltaY * 0.002)));
      rest();
    },
    { passive: false },
  );

  /** Sizes the canvas for the room it has and the screen it is on. */
  function fit() {
    const { clientWidth: width, clientHeight: height } = canvas.parentElement!;
    const ratio = sharpness(width, height).map;
    size = { width, height };
    canvas.width = width * ratio;
    canvas.height = height * ratio;
    context.setTransform(ratio, 0, 0, ratio, 0, 0);
    invalidate();
  }
  new ResizeObserver(fit).observe(canvas.parentElement!);
  // Another screen may have other pixels: the window can be dragged across.
  (function watch() {
    const same = matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    same.addEventListener(
      "change",
      () => {
        fit();
        watch();
      },
      { once: true },
    );
  })();

  // Leaves room for the dashed outer ring.
  const radius = () => Math.min(size.width, size.height) * 0.4 * zoom;
  const flatScale = () => Math.max(size.width / 360, size.height / 150) * zoom;

  /** Screen position, or null when on the far side of the globe. */
  function project([lon, lat]: LonLat, lift = 0): [number, number] | null {
    const delta = wrap(lon - view.lon);
    if (!globe) {
      const scale = flatScale();
      return [size.width / 2 + delta * scale, size.height / 2 - (lat - view.lat) * scale];
    }
    const [phi, phi0, lambda] = [lat * RAD, view.lat * RAD, delta * RAD];
    const visible =
      Math.sin(phi0) * Math.sin(phi) + Math.cos(phi0) * Math.cos(phi) * Math.cos(lambda);
    if (visible < 0) return null;
    const r = radius() * (1 + lift);
    return [
      size.width / 2 + r * Math.cos(phi) * Math.sin(lambda),
      size.height / 2 -
        r * (Math.cos(phi0) * Math.sin(phi) - Math.sin(phi0) * Math.cos(phi) * Math.cos(lambda)),
    ];
  }

  function drawGlobe(target: CanvasRenderingContext2D) {
    const [cx, cy, r] = [size.width / 2, size.height / 2, radius()];
    const fill = target.createRadialGradient(cx - r * 0.3, cy - r * 0.3, r * 0.1, cx, cy, r);
    fill.addColorStop(0, "#10262d");
    fill.addColorStop(1, "#081217");
    target.beginPath();
    target.arc(cx, cy, r, 0, Math.PI * 2);
    target.fillStyle = fill;
    target.fill();
    // A glow from two strokes: canvas shadows are slow.
    for (const [width, alpha] of [
      [7, 0.08],
      [1.2, 0.5],
    ]) {
      target.strokeStyle = `rgba(110,231,183,${alpha})`;
      target.lineWidth = width;
      target.stroke();
    }

    const projection = geoOrthographic()
      .scale(r)
      .translate([cx, cy])
      .rotate([-view.lon, -view.lat])
      .clipAngle(90);
    target.beginPath();
    geoPath(projection, target)(geoGraticule10());
    target.strokeStyle = "rgba(110,231,183,.07)";
    target.lineWidth = 1;
    target.stroke();

    target.beginPath();
    target.arc(cx, cy, r * 1.12, 0, Math.PI * 2);
    target.setLineDash([1, 7]);
    target.strokeStyle = "rgba(110,231,183,.28)";
    target.lineWidth = 6;
    target.stroke();
    target.setLineDash([]);
  }

  function drawLand(target: CanvasRenderingContext2D) {
    const dot = Math.max(1, globe ? radius() / 130 : flatScale() * 0.75);
    const half = dot / 2;
    target.fillStyle = "rgba(110,231,183,.38)";
    if (!globe) {
      for (const { lon, lat } of dots) {
        const point = project([lon, lat]);
        if (point) target.fillRect(point[0] - half, point[1] - half, dot, dot);
      }
      return;
    }
    const [cx, cy, r] = [size.width / 2, size.height / 2, radius()];
    const sin0 = Math.sin(view.lat * RAD);
    const cos0 = Math.cos(view.lat * RAD);
    const sinView = Math.sin(view.lon * RAD);
    const cosView = Math.cos(view.lon * RAD);
    for (const { sinLat, cosLat, sinLon, cosLon } of dots) {
      // cos and sin of the longitude relative to the view.
      const cosDelta = cosLon * cosView + sinLon * sinView;
      if (sin0 * sinLat + cos0 * cosLat * cosDelta < 0) continue;
      const sinDelta = sinLon * cosView - cosLon * sinView;
      const x = cx + r * cosLat * sinDelta;
      const y = cy - r * (cos0 * sinLat - sin0 * cosLat * cosDelta);
      target.fillRect(x - half, y - half, dot, dot);
    }
  }

  // The globe and land change only when the view does, so they have a canvas
  // of their own under the one for hosts and links, which is drawn far more often.
  const backdrop = h("canvas", { "aria-hidden": "true" });
  canvas.before(backdrop);
  let backdropKey = "";

  /** In place of the backdrop while the globe is shown. */
  let sphere: Globe | null = null;
  /** Without WebGL the globe is drawn like the flat map. */
  let noSphere = false;

  /** True if the graphics card has drawn the globe. */
  function drawSphere() {
    if (!globe || noSphere) {
      sphere?.release();
      sphere = null;
      return false;
    }
    sphere ??= createGlobe(dots);
    if (!sphere) {
      noSphere = true;
      return false;
    }
    if (!sphere.canvas.isConnected) canvas.before(sphere.canvas);
    // The flat map under it would only take memory.
    if (backdrop.width) backdrop.width = backdrop.height = 0;
    const r = radius();
    const ratio = sharpness(size.width, size.height).land;
    const shown = { ...size, ratio, radius: r, dot: Math.max(1, r / 130), lon: view.lon, lat: view.lat };
    // A lost context is replaced on the next frame.
    if (!sphere.draw(shown, backdropKey === "")) {
      sphere.release();
      sphere = null;
      invalidate();
    }
    backdropKey = "sphere";
    return true;
  }

  function drawBackdrop() {
    const ratio = sharpness(size.width, size.height).land;
    const key = [globe, size.width, size.height, ratio, view.lon.toFixed(1), view.lat.toFixed(1), zoom.toFixed(3)].join();
    if (key === backdropKey) return;
    backdropKey = key;
    const target = backdrop.getContext("2d")!;
    const [wide, high] = [Math.round(size.width * ratio), Math.round(size.height * ratio)];
    if (backdrop.width !== wide || backdrop.height !== high) {
      backdrop.width = wide;
      backdrop.height = high;
    } else {
      target.setTransform(1, 0, 0, 1, 0, 0);
      target.clearRect(0, 0, wide, high);
    }
    target.setTransform(ratio, 0, 0, ratio, 0, 0);
    if (globe) drawGlobe(target);
    drawLand(target);
  }

  /** Boxes already used in this frame, so that labels do not cover each other. */
  let boxes: Box[] = [];

  /** Widths of label texts: measuring is not free, and the same few come every frame. */
  const widths = new Map<string, number>();
  const FONT = "600 10px ui-monospace, Menlo, monospace";

  function label(x: number, y: number, text: string, color: string): Box {
    let width = widths.get(text);
    if (width === undefined) {
      context.font = FONT;
      width = context.measureText(text).width + 10;
      if (widths.size > 500) widths.clear();
      widths.set(text, width);
    }
    const wide = width;
    const height = 17;
    const positions = [
      [x + 9, y - 9],
      [x - 9 - width, y - 9],
      [x - width / 2, y + 10],
      [x - width / 2, y - 10 - height],
      [x + 9, y + 10],
      [x - 9 - width, y - 10 - height],
    ].map(([left, top]) => ({
      left: Math.max(2, Math.min(left, size.width - wide - 2)),
      top: Math.max(2, Math.min(top, size.height - height - 2)),
      width: wide,
    }));
    const box =
      positions.find((p) =>
        boxes.every(
          (other) =>
            p.left + p.width < other.left || other.left + other.width < p.left || Math.abs(p.top - other.top) > height,
        ),
      ) ?? positions[0];
    boxes.push(box);
    // A pixel around it for the outline, which lies half outside.
    mark(`label ${color} ${text}`, 2, box.left - 1, box.top - 1, wide + 2, height + 2, (c) => {
      c.fillStyle = "rgba(8,16,20,.9)";
      c.fillRect(1, 1, wide, height);
      c.strokeStyle = color;
      c.lineWidth = 0.7;
      c.strokeRect(1, 1, wide, height);
      c.font = FONT;
      c.fillStyle = color;
      c.textBaseline = "middle";
      c.fillText(text, 6, 1 + height / 2);
    });
    return box;
  }

  // Hosts, their labels and this computer are small pictures of their own on
  // top of the canvas. Turning the map only moves them, where drawing them
  // into the canvas would send all of it to the screen again on every frame.
  const marks = h("div", { class: "map-marks", "aria-hidden": "true" });
  canvas.after(marks);
  type Mark = { element: HTMLElement; at: string };
  /** The pictures now on the map by what they show, and those of the frame before. */
  let shown = new Map<string, Mark[]>();
  let before = new Map<string, Mark[]>();
  const pixels = () => window.devicePixelRatio || 1;
  /** On the grid of the screen, so that pictures stay sharp and keep their distances. */
  const snap = (value: number) => Math.round(value * pixels()) / pixels();

  /** Puts a picture at a place, taking one of the frame before that shows the same. */
  function put(key: string, at: string, make: () => HTMLElement) {
    const mark = before.get(key)?.pop() ?? { element: marks.appendChild(make()), at: "" };
    if (mark.at !== at) {
      mark.element.style.transform = at;
      mark.at = at;
    }
    const alike = shown.get(key);
    if (alike) alike.push(mark);
    else shown.set(key, [mark]);
  }

  /** A picture `width` by `height` with its corner at a point; `paint` draws it once. */
  function mark(
    key: string,
    level: number,
    left: number,
    top: number,
    width: number,
    height: number,
    paint: (c: CanvasRenderingContext2D) => void,
  ) {
    const ratio = pixels();
    // One made for another screen would be blurred on this one.
    put(`${ratio} ${key}`, `translate(${snap(left)}px,${snap(top)}px)`, () => {
      const picture = h("canvas", { width: Math.ceil(width * ratio), height: Math.ceil(height * ratio) });
      picture.style.width = `${Math.ceil(width * ratio) / ratio}px`;
      picture.style.height = `${Math.ceil(height * ratio) / ratio}px`;
      picture.style.zIndex = String(level);
      const c = picture.getContext("2d")!;
      c.scale(ratio, ratio);
      paint(c);
      return picture;
    });
  }

  /** A faint line from where a host really is to where it is shown. */
  function leader([x, y]: Point, [toX, toY]: Point) {
    const angle = Math.atan2(toY - y, toX - x);
    const at = `translate(${x.toFixed(1)}px,${y.toFixed(1)}px) rotate(${angle.toFixed(3)}rad) scaleX(${Math.hypot(toX - x, toY - y).toFixed(1)})`;
    put("leader", at, () => h("i", { class: "leader" }));
  }

  /** Starts a frame's pictures; `settle` then takes away those no longer shown. */
  function unsettle() {
    before = shown;
    shown = new Map();
  }
  function settle() {
    for (const left of before.values()) for (const { element } of left) element.remove();
    before = new Map();
  }
  /** All of them anew, as after the window was out of sight. */
  function forget() {
    unsettle();
    settle();
  }

  type Point = [number, number];
  /** A link as a function of how far along it is; null where it is hidden. */
  type Path = (t: number) => Point | null;

  /** A great circle, lifted off the globe or bowed on the flat map. */
  function geoLink(from: Location, to: Location): Path {
    const a: LonLat = [from.lon, from.lat];
    const b: LonLat = [to.lon, to.lat];
    const along = geoInterpolate(a, b);
    const height = Math.min(0.18, geoDistance(a, b) * 0.12);
    return (t) => {
      if (globe) return project(along(t), Math.sin(Math.PI * t) * height);
      const [start, end] = [project(a)!, project(b)!];
      const length = Math.hypot(end[0] - start[0], end[1] - start[1]);
      return screenLink(start, end, Math.min(40, length * 0.18))(t);
    };
  }

  /** For nodes moved aside, whose geographic position says nothing. */
  function screenLink(start: Point, end: Point, bow: number): Path {
    return (t) => [
      start[0] + (end[0] - start[0]) * t,
      start[1] + (end[1] - start[1]) * t - Math.sin(Math.PI * t) * bow,
    ];
  }

  /** Strokes the part of a path between two fractions of its length. */
  function strokePath(at: Path, from: number, to: number) {
    context.beginPath();
    let drawing = false;
    for (let i = 0; i <= 64; i++) {
      const point = at(from + (to - from) * (i / 64));
      if (!point) drawing = false;
      else if (drawing) context.lineTo(...point);
      else {
        context.moveTo(...point);
        drawing = true;
      }
    }
    context.stroke();
  }

  /** Strokes a path with a soft halo, in the current stroke style. */
  function glow(at: Path, to: number, width: number) {
    const alpha = context.globalAlpha;
    context.globalAlpha = alpha * 0.22;
    context.lineWidth = width * 3.5;
    strokePath(at, 0, to);
    context.globalAlpha = alpha;
    context.lineWidth = width;
    strokePath(at, 0, to);
  }

  /** A notched arrowhead on the path at `t`, pointing along it. */
  function arrow(at: Path, t: number, length: number, color: string) {
    const tip = at(t);
    const behind = at(Math.max(0, t - 0.02));
    const ahead = at(Math.min(1, t + 0.02));
    if (!tip || !behind || !ahead) return;
    context.save();
    context.translate(...tip);
    context.rotate(Math.atan2(ahead[1] - behind[1], ahead[0] - behind[0]));
    context.beginPath();
    context.moveTo(length * 0.5, 0);
    context.lineTo(-length * 0.6, -length * 0.55);
    context.lineTo(-length * 0.25, 0);
    context.lineTo(-length * 0.6, length * 0.55);
    context.closePath();
    context.fillStyle = color;
    context.fill();
    context.restore();
  }

  /**
   * A dim track with the finished share lit up from the sending end, an
   * arrowhead at the front and smaller ones flowing behind it.
   */
  function drawTransfer(link: Path, { direction, progress, done }: TransferState, time: number) {
    // `link` runs from this computer to the server.
    const along: Path = direction === "upload" ? link : (t) => link(1 - t);
    const color = done ? COLORS.accent : COLORS[direction];
    context.save();
    context.strokeStyle = color;
    context.lineCap = "round";
    context.lineWidth = 1.4;
    context.globalAlpha = done ? 1 : 0.45;
    strokePath(along, 0, 1);
    context.globalAlpha = 1;
    if (!done) {
      glow(along, progress, 3.6);
      if (!reducedMotion.matches && progress > 0.1) {
        for (let i = 0; i < 3; i++) arrow(along, ((time / 1100 + i / 3) % 1) * progress, 8, color);
      }
      arrow(along, progress, 15, "#f4fffb");
    }
    context.restore();
  }

  function drawLink(at: Path, hostId: string, time: number) {
    inked = true;
    if (store.transfer?.hostId === hostId) return drawTransfer(at, store.transfer, time);
    const status = hostState(hostId).status;
    const color = status === "connecting" ? COLORS.connecting : COLORS.accent;

    context.save();
    context.strokeStyle = color;
    if (status === "connecting") context.setLineDash([5, 5]);
    context.lineDashOffset = reducedMotion.matches ? 0 : -time / 40;
    glow(at, 1, 1.6);

    if (status === "connected" && !reducedMotion.matches) {
      if (resting) {
        if (inFront) tracks.push(Array.from({ length: LIGHT_STEPS + 1 }, (_, i) => at(i / LIGHT_STEPS)));
      } else {
        // The picture is changing anyway, so the light is drawn into it.
        const t = (time / LIGHT_TIME) % 1;
        const point = at(t);
        if (point) {
          lit = true;
          context.globalAlpha = lightOpacity(t);
          context.beginPath();
          context.arc(point[0], point[1], LIGHT / 2, 0, Math.PI * 2);
          context.fillStyle = "#effffa";
          context.fill();
        }
      }
    }
    context.restore();
  }

  // A light travelling along a link is the only thing that moves on a map at
  // rest. Drawing it would mean a new picture thirty times a second, each one
  // passed through three processes; as an element of the page with an
  // animation of its own it is moved by the system's compositor instead.
  const lights = h("div", { class: "map-lights", "aria-hidden": "true" });
  canvas.after(lights);
  let lightsKey = "";
  let running: Animation[] = [];
  /** Whether the picture being drawn is at rest, and the links whose lights the page is to move. */
  let resting = false;
  let tracks: (Point | null)[][] = [];
  /** A light was drawn into the picture. */
  let lit = false;

  function showLights(paths: (Point | null)[][]) {
    const frames = paths.flatMap((points) => {
      let last = points.find((point) => point !== null);
      if (!last) return [];
      return [
        points.map((point, i) => {
          last = point ?? last!;
          return {
            transform: `translate(${last[0].toFixed(1)}px,${last[1].toFixed(1)}px)`,
            opacity: point ? lightOpacity(i / LIGHT_STEPS) : 0,
          };
        }),
      ];
    });
    const key = JSON.stringify(frames);
    if (key === lightsKey) return;
    lightsKey = key;
    // An animation outlives its element: left alone, each would go on being
    // worked out for every frame, for nothing.
    for (const animation of running) animation.cancel();
    const dots = frames.map(() => h("i"));
    lights.replaceChildren(...dots);
    running = dots.map((dot, i) => {
      const animation = dot.animate(frames[i], { duration: LIGHT_TIME, iterations: Infinity });
      // Where a light drawn at this moment would be: nothing jumps when the
      // map comes to rest or the links are laid out anew.
      animation.startTime = 0;
      return animation;
    });
  }

  /**
   * Screen positions for the hosts, spread into a column where several would
   * cover each other or this computer. Follows the store order, so that
   * selecting a host never moves the others.
   */
  function layout<T extends { location: Location }>(hosts: T[], home: Point | null) {
    const taken: Point[] = home ? [home] : [];
    const free = ([x, y]: Point) => taken.every(([tx, ty]) => Math.hypot(tx - x, ty - y) >= 16);
    return hosts.flatMap((host) => {
      const point = project([host.location.lon, host.location.lat]);
      if (!point) return [];
      const atHome = home !== null && Math.hypot(point[0] - home[0], point[1] - home[1]) < 16;
      const base: Point = atHome ? [home[0] + 20, home[1]] : point;
      let spot = base;
      for (let step = 1; !free(spot) && step <= 12; step++) {
        // 20px down, 20px up, 40px down, ... : labels are 17px tall.
        const offset = 20 * Math.ceil(step / 2) * (step % 2 ? 1 : -1);
        spot = [base[0], base[1] + offset];
      }
      taken.push(spot);
      const anchor = atHome ? home : point;
      const moved = spot[0] !== point[0] || spot[1] !== point[1];
      return [{ host, spot, anchor, moved, pulled: false }];
    });
  }

  /** How far the transferring server has been drawn out, 0 to 1. */
  let pull = 0;

  /**
   * A server next to this computer would leave the transfer no room to be
   * seen, so its node is drawn out into open space while data moves.
   */
  function pullOut(node: { spot: Point; moved: boolean; pulled: boolean }, home: Point) {
    const [x, y] = node.spot;
    if (Math.hypot(x - home[0], y - home[1]) >= Math.min(220, size.width * 0.35)) return;
    pull = reducedMotion.matches ? 1 : Math.min(1, pull + 0.07);
    const eased = 1 - (1 - pull) ** 3;
    const goalX = Math.max(110, home[0] - size.width * 0.17);
    const goalY = Math.min(size.height - 50, home[1] + size.height * 0.2);
    node.spot = [x + (goalX - x) * eased, y + (goalY - y) * eased];
    node.moved = node.pulled = true;
  }

  /** `atRest`: no more moves than the lights on the links, which the page then moves itself. */
  /** The canvas holds something: links, or a host being pointed out. */
  let inked = false;

  function draw(time: number, atRest: boolean) {
    // Left alone when empty: a canvas that was touched goes to the screen again.
    if (inked) context.clearRect(0, 0, size.width, size.height);
    inked = false;
    if (!drawSphere()) drawBackdrop();
    resting = atRest;
    tracks = [];
    lit = false;
    unsettle();

    const local = localCity();
    const home = project([local.lon, local.lat]);
    const located = store.hosts.flatMap((host) => {
      const location = hostLocation(host);
      return location ? [{ ...host, location }] : [];
    });
    const placed = layout(located, home);
    /** Whether other hosts are in the same place, so a city code is not enough. */
    const sharesPlace = ({ lat, lon }: Location) =>
      located.filter((h) => Math.abs(h.location.lat - lat) < 0.5 && Math.abs(h.location.lon - lon) < 0.5).length > 1;

    const transfer = store.transfer;
    const sending = placed.find((node) => node.host.id === transfer?.hostId);
    if (!transfer) pull = 0;
    else if (sending && home) pullOut(sending, home);

    for (const { host, spot, anchor, moved, pulled } of placed) {
      const status = hostState(host.id).status;
      const linked = status === "connected" || status === "connecting";
      if (pulled && home) {
        if (linked) drawLink(screenLink(home, spot, 28), host.id, time);
      } else if (moved) {
        leader(anchor, spot);
        if (linked && home) drawLink(screenLink(home, spot, 10), host.id, time);
      } else if (linked) {
        drawLink(geoLink(local, host.location), host.id, time);
      }
    }
    // Hosts on the far side of the globe still show the part of their link.
    for (const host of located) {
      const { status } = hostState(host.id);
      if ((status === "connected" || status === "connecting") && !placed.some((p) => p.host.id === host.id)) {
        drawLink(geoLink(local, host.location), host.id, time);
      }
    }

    markers = [];
    // Dots are reserved first so that no label covers one.
    boxes = placed.map(({ spot: [x, y] }) => ({ left: x - 8, top: y - 8, width: 16 }));
    if (home) boxes.push({ left: home[0] - 8, top: home[1] - 8, width: 16 });

    for (const { host, spot, pulled } of placed) {
      const [x, y] = spot.map(snap);
      const { status, latencyMs } = hostState(host.id);
      const moving = transfer?.hostId === host.id ? transfer : null;
      const color = moving
        ? moving.done
          ? COLORS.accent
          : COLORS[moving.direction]
        : status === "connected" ? COLORS.accent : status === "connecting" ? COLORS.connecting : status === "failed" ? COLORS.failed : COLORS.idle;
      if (moving && !moving.done) {
        const beat = reducedMotion.matches ? 0.5 : (time / 900) % 1;
        inked = true;
        context.save();
        context.globalAlpha = 0.7 * (1 - beat);
        context.beginPath();
        context.arc(x, y, 8 + beat * 16, 0, Math.PI * 2);
        context.strokeStyle = color;
        context.lineWidth = 2;
        context.stroke();
        context.restore();
      }
      mark(`host ${color}`, 1, x - 8, y - 8, 16, 16, (c) => {
        c.beginPath();
        c.arc(8, 8, 3.5, 0, Math.PI * 2);
        c.fillStyle = color;
        c.fill();
        c.beginPath();
        c.arc(8, 8, 7, 0, Math.PI * 2);
        c.strokeStyle = color;
        c.lineWidth = 1;
        c.stroke();
      });
      const marker: (typeof markers)[number] = { x, y, hostId: host.id };
      markers.push(marker);
      // A drawn-out node is no longer where its city code would put it.
      const shared = pulled || sharesPlace(host.location);
      if (shared || host.id === store.activeId || status === "connected") {
        const name = host.name.length > 22 ? `${host.name.slice(0, 21)}…` : host.name;
        const latency = latencyMs === undefined ? "" : ` ${latencyMs} ms`;
        marker.label = label(x, y, `${shared ? name : host.location.code}${latency}`, color);
      }
      if (host.id === store.activeId && !moving) {
        // "Target lock": a frame that closes in on the selected host.
        const progress = reducedMotion.matches ? 1 : Math.min(1, (time - lockStarted) / 700);
        const frame = (c: CanvasRenderingContext2D, x: number, y: number, half: number) => {
          c.strokeStyle = color;
          c.lineWidth = 1.4;
          for (const [sx, sy] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
            c.beginPath();
            c.moveTo(x + sx * half, y + sy * (half - 5));
            c.lineTo(x + sx * half, y + sy * half);
            c.lineTo(x + sx * (half - 5), y + sy * half);
            c.stroke();
          }
        };
        if (progress < 1) {
          inked = true;
          frame(context, x, y, 9 + 40 * (1 - progress) ** 3);
        } else {
          mark(`lock ${color}`, 1, x - 12, y - 12, 24, 24, (c) => frame(c, 12, 12, 9));
        }
      }
    }

    if (home) {
      const [x, y] = home.map(snap);
      mark("home", 3, x - 7, y - 7, 14, 14, (c) => {
        c.beginPath();
        c.moveTo(7, 1);
        c.lineTo(13, 7);
        c.lineTo(7, 13);
        c.lineTo(1, 7);
        c.closePath();
        c.fillStyle = COLORS.local;
        c.fill();
      });
      label(x, y, `${local.code} 本机`, COLORS.local);
    }
    settle();
    showLights(tracks);
  }

  const terminals = document.getElementById("terminals")!;
  // The terminal filling the window hides the map, and shows it again.
  new MutationObserver(invalidate).observe(terminals, { attributes: true, attributeFilter: ["class"] });
  on(["hosts", "status", "active", "local", "latency"], invalidate);
  for (const type of ["pointerup", "wheel", "click"]) {
    root.addEventListener(type, invalidate, { passive: true });
  }
  reducedMotion.addEventListener("change", invalidate);
  // The turning globe and the lights on the links are there to be looked at.
  // They stop while another app is being worked in, and so does their cost.
  let inFront = true;
  for (const [event, front] of [["tauri://focus", true], ["tauri://blur", false]] as const) {
    void listen(event, () => {
      if (inFront === front) return;
      inFront = front;
      invalidate();
    });
  }
  // While the window is out of sight the system may take back what the
  // canvases hold, and nothing here draws again by itself.
  const redraw = () => {
    backdropKey = "";
    inked = true;
    forget();
    invalidate();
  };
  document.addEventListener("visibilitychange", () => document.hidden || redraw());
  for (const each of [canvas, backdrop]) each.addEventListener("contextrestored", redraw);

  let lastFrame = 0;
  /** The last picture was drawn at rest. */
  let rested = false;
  function frame(time: number) {
    waiting = null;
    if (!size.width || !size.height) return;
    // Nothing to draw behind a terminal that fills the window.
    if (terminals.classList.contains("expanded") && !root.classList.contains("expanded")) {
      showLights([]);
      rested = false;
      return;
    }

    const still = reducedMotion.matches;
    const turning = goal !== null || drag !== null;
    const drifts = globe && inFront && !turning && !pointed && !store.transfer && !still;
    const spinning = drifts && time >= restUntil;
    const marching = !still && store.hosts.some((host) => hostState(host.id).status === "connecting");
    const locking = time - lockStarted < 800;
    const busy = turning || locking || store.transfer !== null;
    const atRest = !busy && !spinning;

    if (dirty || busy || marching || spinning || atRest !== rested) {
      // Not the whole of a pause: the globe would leap on turning again.
      const elapsed = Math.min(250, time - lastFrame);
      lastFrame = time;
      dirty = false;

      // Eastwards, as the Earth turns.
      if (spinning) view.lon = wrap(view.lon - (SPIN * elapsed) / 1000);

      if (goal) {
        // The same speed whatever the frame rate.
        const ease = still ? 1 : 1 - 0.91 ** (elapsed / 33);
        view.lon = wrap(view.lon + wrap(goal.lon - view.lon) * ease);
        view.lat += (goal.lat - view.lat) * ease;
        if (Math.abs(wrap(goal.lon - view.lon)) < 0.1 && Math.abs(goal.lat - view.lat) < 0.1) {
          view.lon = goal.lon;
          view.lat = goal.lat;
          goal = null;
          dirty = true;
          rest();
        }
      }
      draw(time, atRest);
      rested = atRest;
    }

    // The next frame is asked for when it is due and not sixty times a second:
    // every request wakes the app as well as the page. With nothing moving,
    // none is asked for until something changes.
    if (busy || dirty) next();
    else if (marching) next(MARCH_FRAME);
    // On a small globe the surface moves slowly, and fewer frames show as much,
    // unless a light is travelling over it.
    else if (spinning) next(Math.max(50, Math.min(lit ? 80 : 160, (1000 * SPIN_STEP) / (radius() * SPIN * RAD))));
    else if (drifts) next(restUntil - time);
  }
  expand(true);
  focusActive();
}
