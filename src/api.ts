// Typed wrappers around the Tauri commands in src-tauri/src/lib.rs.

import { getVersion } from "@tauri-apps/api/app";
import { Channel, invoke } from "@tauri-apps/api/core";

export type AuthMethod =
  | { type: "password" }
  | { type: "key"; path: string }
  | { type: "agent" };

export interface Location {
  code: string;
  name: string;
  lat: number;
  lon: number;
}

export interface PublicLocation {
  ip: string;
  direct: boolean;
  city: string | null;
  lat: number | null;
  lon: number | null;
}

export interface Host {
  id: string;
  name: string;
  address: string;
  port: number;
  username: string;
  auth: AuthMethod;
  location: Location | null;
  /** Filled in by the backend from the address. */
  locatedAddress?: string | null;
  lan?: boolean;
}

export interface Process {
  pid: number;
  user: string;
  cpu: number;
  memory: number;
  command: string;
}

export interface Snapshot {
  supported: boolean;
  os: string;
  cpuCount: number;
  cpuPercent: number | null;
  memoryTotal: number;
  memoryUsed: number;
  rxRate: number | null;
  txRate: number | null;
  diskTotal: number;
  diskUsed: number;
  diskPercent: number;
  processes: Process[];
}

export interface FileEntry {
  name: string;
  isDir: boolean;
  size: number;
  modified: number | null;
}

export interface Listing {
  path: string;
  entries: FileEntry[];
}

export interface Found {
  path: string;
  isDir: boolean;
  /** Its place among all the entries looked at. */
  number: number;
}

export interface SearchMatch {
  path: string;
  isDir: boolean;
  /** Matched by what the file says, not by its name. */
  content: boolean;
}

/** What a running search has looked at and found since the last update. */
export interface SearchUpdate {
  scanned: number;
  seen: Found[];
  matches: SearchMatch[];
  /** Every name has been looked at; only contents may follow. */
  namesDone: boolean;
}

export interface SearchSummary {
  scanned: number;
  stopped: boolean;
  truncated: boolean;
  unreadable: boolean;
}

export type Charset = "UTF-8" | "GBK" | "Big5" | "bytes";

export interface TextFile {
  text: string;
  encoding: Charset;
  bom: boolean;
  crlf: boolean;
  /** Tells whether the file has been changed since it was read. */
  version: string;
}

export interface Progress {
  done: number;
  total: number;
  /** Set for folder uploads. */
  filesDone?: number;
  files?: number;
  current?: string;
}

export interface HostKeyPrompt {
  id: number;
  hostId: string;
  host: string;
  port: number;
  algorithm: string;
  fingerprint: string;
  otherKeysKnown: boolean;
}

function progressChannel(onProgress: (p: Progress) => void) {
  const channel = new Channel<Progress>();
  channel.onmessage = onProgress;
  return channel;
}

/** How far a host is open to AI tools. */
export type AgentLevel = "closed" | "read" | "confirm" | "allow";

/** One operation an AI tool asked for, and how it ended. */
export interface AgentEntry {
  /** Seconds since the Unix epoch. */
  at: number;
  client: string;
  host: string | null;
  action: string;
  outcome: "done" | "failed" | "denied" | "refused";
  detail: string | null;
}

/** One thing that can be put into a tool: the MCP server or the skill. */
export interface AgentPart {
  installed: boolean;
  /** What is installed is of another copy of this app. */
  stale: boolean;
  path: string;
}

export interface AgentTool {
  id: string;
  name: string;
  /** The tool is on this computer. */
  detected: boolean;
  server: AgentPart;
  /** `null`: the tool has no documented place for skills. */
  skill: AgentPart | null;
  /** `null`: no plugin this app can make for the tool. */
  plugin: AgentPart | null;
}

export type AgentPartName = "server" | "skill" | "plugin";

export interface AgentPanel {
  listening: boolean;
  /** The user stopped everything AI tools do, for now. */
  paused: boolean;
  /** An AI tool that finds the app closed may start it. */
  autostart: boolean;
  levels: Record<string, AgentLevel>;
  /** Newest last. */
  activity: AgentEntry[];
  tools: AgentTool[];
  /** What starts the server, for a tool that is set up by hand. */
  command: string;
  args: string[];
}

export interface AgentPreview {
  path: string;
  snippet: string;
  backup: string | null;
}

/** A change an AI tool wants to make on a host whose changes are asked about. */
export interface AgentAsk {
  id: number;
  client: string;
  host: string;
  address: string;
  action: string;
  reason: string | null;
  seconds: number;
  /** It can be agreed to for the rest of the tool's session. */
  rememberable: boolean;
}

export const api = {
  locateSelf: () => invoke<PublicLocation>("locate_self"),

  listHosts: () => invoke<Host[]>("list_hosts"),
  saveHost: (host: Host, secret: string | null) =>
    invoke<Host>("save_host", { host, secret }),
  deleteHost: (id: string) => invoke<void>("delete_host", { id }),
  locateHost: (id: string) => invoke<Host>("locate_host", { id }),

  connect: (hostId: string) => invoke<void>("connect", { hostId }),
  ping: (hostId: string) => invoke<number>("ping", { hostId }),
  cancelConnect: (hostId: string) => invoke<void>("cancel_connect", { hostId }),
  disconnect: (hostId: string) => invoke<void>("disconnect", { hostId }),
  answerHostKey: (id: number, accept: boolean) =>
    invoke<void>("answer_host_key", { id, accept }),
  /** Stopped with `cancelTransfer`. */
  search(
    hostId: string,
    searchId: string,
    path: string,
    query: string,
    recursive: boolean,
    content: boolean,
    onUpdate: (update: SearchUpdate) => void,
  ) {
    const channel = new Channel<SearchUpdate>();
    channel.onmessage = onUpdate;
    return invoke<SearchSummary>("sftp_search", { hostId, searchId, path, query, recursive, content, onUpdate: channel });
  },
  /** `encoding` null to have it recognised. */
  readText: (hostId: string, path: string, encoding: Charset | null) =>
    invoke<TextFile>("sftp_read_text", { hostId, path, encoding }),
  /** Resolves to the new version. */
  writeText: (
    hostId: string,
    path: string,
    file: {
      text: string;
      encoding: Charset;
      bom: boolean;
      crlf: boolean;
      /** Refuse if the file is no longer this version; null to overwrite. */
      expected: string | null;
      /** Keep the old content in `path` plus this. */
      backup: string | null;
    },
  ) => invoke<string>("sftp_write_text", { hostId, path, ...file }),
  monitorSample: (hostId: string) =>
    invoke<Snapshot>("monitor_sample", { hostId }),

  agentPanel: () => invoke<AgentPanel>("agent_panel"),
  agentSetLevel: (hostId: string, level: AgentLevel) => invoke<void>("agent_set_level", { hostId, level }),
  agentSetPaused: (paused: boolean) => invoke<void>("agent_set_paused", { paused }),
  agentSetAutostart: (autostart: boolean) => invoke<void>("agent_set_autostart", { autostart }),
  agentAnswer: (id: number, allow: boolean, remember: boolean) => invoke<void>("agent_answer", { id, allow, remember }),
  agentToolPreview: (tool: string, part: AgentPartName) => invoke<AgentPreview>("agent_tool_preview", { tool, part }),
  agentToolInstall: (tool: string, part: AgentPartName) => invoke<void>("agent_tool_install", { tool, part }),
  agentToolRemove: (tool: string, part: AgentPartName) => invoke<void>("agent_tool_remove", { tool, part }),

  /** The version of this app. */
  version: () => getVersion(),
  /** The version of a newer release, if one has been published. */
  checkUpdate: () => invoke<{ version: string } | null>("update_check"),
  /**
   * Downloads it and puts it in place of this app, which then starts again:
   * the promise settles only when that could not be done.
   */
  installUpdate(onProgress: (progress: { done: number; total: number | null }) => void) {
    const channel = new Channel<{ done: number; total: number | null }>();
    channel.onmessage = onProgress;
    return invoke<void>("update_install", { onProgress: channel });
  },

  /** Lets the backend send more: it holds output the screen is not ready for. */
  termShown: (termId: string, bytes: number) => invoke<void>("term_shown", { termId, bytes }),

  termOpen(
    termId: string,
    hostId: string | null,
    cols: number,
    rows: number,
    onData: (bytes: Uint8Array) => void,
  ) {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (buffer) => onData(new Uint8Array(buffer));
    return invoke<void>("term_open", {
      termId,
      hostId,
      cols,
      rows,
      onData: channel,
    });
  },
  termCwd: (termId: string) => invoke<string | null>("term_cwd", { termId }),
  termWrite: (termId: string, data: string) =>
    invoke<void>("term_write", { termId, data }),
  termResize: (termId: string, cols: number, rows: number) =>
    invoke<void>("term_resize", { termId, cols, rows }),
  termClose: (termId: string) => invoke<void>("term_close", { termId }),

  list: (hostId: string, path: string) =>
    invoke<Listing>("sftp_list", { hostId, path }),
  exists: (hostId: string, path: string) =>
    invoke<boolean>("sftp_exists", { hostId, path }),
  download: (
    hostId: string,
    transferId: string,
    remote: string,
    local: string,
    onProgress: (p: Progress) => void,
  ) =>
    invoke<void>("sftp_download", {
      hostId,
      transferId,
      remote,
      local,
      onProgress: progressChannel(onProgress),
    }),
  upload: (
    hostId: string,
    transferId: string,
    local: string,
    remote: string,
    onProgress: (p: Progress) => void,
  ) =>
    invoke<void>("sftp_upload", {
      hostId,
      transferId,
      local,
      remote,
      onProgress: progressChannel(onProgress),
    }),
  uploadFolder: (
    hostId: string,
    transferId: string,
    local: string,
    remote: string,
    onProgress: (p: Progress) => void,
  ) =>
    invoke<{ files: number; skipped: number }>("sftp_upload_folder", {
      hostId,
      transferId,
      local,
      remote,
      onProgress: progressChannel(onProgress),
    }),
  pickUpload: () => invoke<{ path: string; isDir: boolean } | null>("pick_upload"),
  downloadFolder: (
    hostId: string,
    transferId: string,
    remote: string,
    local: string,
    onProgress: (p: Progress) => void,
  ) =>
    invoke<{ files: number; skipped: number }>("sftp_download_folder", {
      hostId,
      transferId,
      remote,
      local,
      onProgress: progressChannel(onProgress),
    }),
  inspect: (hostId: string, transferId: string, path: string) =>
    invoke<{ kind: "folder" | "file" | "link" | "other"; files: number; folders: number }>(
      "sftp_inspect",
      { hostId, transferId, path },
    ),
  remove: (hostId: string, transferId: string, path: string, onProgress: (p: Progress) => void) =>
    invoke<void>("sftp_remove", { hostId, transferId, path, onProgress: progressChannel(onProgress) }),
  localExists: (path: string) => invoke<boolean>("local_exists", { path }),
  cancelTransfer: (transferId: string) =>
    invoke<void>("sftp_cancel", { transferId }),
};
