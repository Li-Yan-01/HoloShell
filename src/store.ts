// Application state shared by the panels.

import { api, type Host, type Snapshot } from "./api";

export type Status = "idle" | "connecting" | "connected" | "failed";

export const HISTORY = 60;

export interface HostState {
  status: Status;
  latencyMs?: number;
  /** Recent round trips; the shortest is shown. */
  pings: number[];
  /** What was shown, over time. */
  latency: number[];
  snapshot?: Snapshot;
  cpu: number[];
  rx: number[];
  tx: number[];
}

export interface LogEntry {
  time: Date;
  level: "info" | "ok" | "warn" | "error";
  text: string;
}

export interface TransferState {
  hostId: string;
  direction: "upload" | "download";
  /** 0 to 1, as animated; the map reads it on every frame. */
  progress: number;
  done: boolean;
}

type Topic =
  | "hosts"
  | "status"
  | "active"
  | "snapshot"
  | "log"
  | "local"
  | "latency"
  /** Another terminal tab came to the front, or its shell became ready. */
  | "terminal"
  /** A line was entered in the front terminal. */
  | "enter"
  /** Its output paused after that, without the shell naming its directory. */
  | "output"
  /** The shell of the front terminal named its directory. */
  | "directory";

/** Where a shell says it is. `user` is missing when it did not say. */
export interface ShellDirectory {
  user?: string;
  path: string;
}

const listeners = new Map<Topic, Set<() => void>>();

export function on(topics: Topic[], listener: () => void) {
  for (const topic of topics) {
    if (!listeners.has(topic)) listeners.set(topic, new Set());
    listeners.get(topic)!.add(listener);
  }
}

export function emit(topic: Topic) {
  listeners.get(topic)?.forEach((listener) => listener());
}

export const store = {
  hosts: [] as Host[],
  states: new Map<string, HostState>(),
  /** The host shown by the monitor, file and map panels. */
  activeId: null as string | null,
  log: [] as LogEntry[],
  transfer: null as TransferState | null,
  /** The terminal tab in front. */
  terminal: null as { id: string; hostId: string | null; directory?: ShellDirectory } | null,
};

export function hostState(id: string): HostState {
  let state = store.states.get(id);
  if (!state) {
    state = { status: "idle", pings: [], latency: [], cpu: [], rx: [], tx: [] };
    store.states.set(id, state);
  }
  return state;
}

export const hostById = (id: string | null) =>
  store.hosts.find((h) => h.id === id);

export const connectedHosts = () =>
  store.hosts.filter((h) => hostState(h.id).status === "connected");

export function log(level: LogEntry["level"], text: string) {
  store.log.unshift({ time: new Date(), level, text });
  store.log.length = Math.min(store.log.length, 100);
  emit("log");
}

export function setActive(id: string | null) {
  if (store.activeId === id) return;
  store.activeId = id;
  emit("active");
}

export function setStatus(id: string, status: Status) {
  const state = hostState(id);
  state.status = status;
  if (status !== "connected") {
    state.latencyMs = undefined;
    state.pings = [];
    state.latency = [];
    state.snapshot = undefined;
    state.cpu = [];
    state.rx = [];
    state.tx = [];
  }
  emit("status");
}

export async function reloadHosts() {
  store.hosts = await api.listHosts();
  if (!hostById(store.activeId)) store.activeId = store.hosts[0]?.id ?? null;
  emit("hosts");
  emit("active");
}

/**
 * Times one round trip. A reply can queue behind file listings or transfers on
 * the same connection, which would read as a slow network, so the shortest of
 * the last few samples is what gets shown.
 */
export async function sampleLatency(id: string) {
  let sample: number;
  try {
    sample = await api.ping(id);
  } catch {
    return;
  }
  const state = hostState(id);
  if (state.status !== "connected") return;
  state.pings = [...state.pings.slice(-5), sample];
  state.latencyMs = Math.min(...state.pings);
  state.latency = [...state.latency.slice(1 - HISTORY), state.latencyMs];
  emit("latency");
}

setInterval(() => {
  if (!document.hidden) for (const host of connectedHosts()) void sampleLatency(host.id);
}, 5000);
