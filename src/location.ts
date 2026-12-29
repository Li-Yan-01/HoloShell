// Where this computer and the hosts are drawn, derived from IP addresses.

import { api, type Host, type Location, type PublicLocation } from "./api";
import { CITIES, cityByCode } from "./cities";
import { emit, log, store } from "./store";

const TIMEZONES: Record<string, string> = {
  "Asia/Shanghai": "SHA",
  "Asia/Hong_Kong": "HKG",
  "Asia/Taipei": "TPE",
  "Asia/Tokyo": "TYO",
  "Asia/Seoul": "SEL",
  "Asia/Singapore": "SIN",
  "Europe/London": "LON",
  "Europe/Paris": "PAR",
  "Europe/Berlin": "FRA",
  "America/New_York": "NYC",
  "America/Chicago": "CHI",
  "America/Los_Angeles": "SFO",
  "Australia/Sydney": "SYD",
};

const manualCity = () => cityByCode(localStorage.getItem("localCity") ?? "");

/** The last successful lookup, shown until the next one finishes. */
function cached(): { ip: string; direct: boolean; location: Location | null } | null {
  try {
    return JSON.parse(localStorage.getItem("autoLocation") ?? "null");
  } catch {
    return null;
  }
}

export function localCity(): Location {
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  return manualCity() ?? cached()?.location ?? cityByCode(TIMEZONES[zone] ?? "SHA")!;
}

export const localIp = () => (manualCity() ? null : (cached()?.ip ?? null));

/** The shown address was reported abroad and may belong to a proxy. */
export const localIpUncertain = () => !manualCity() && cached()?.direct === false;

function toLocation({ city, lat, lon }: PublicLocation): Location | null {
  const known = CITIES.find((c) => c.name === city);
  if (known) return known;
  if (lat == null || lon == null) return null;
  const name = city ?? "未知";
  return { code: name, name, lat, lon };
}

/** Does nothing, and sends nothing, while a fixed city is chosen. */
export async function refreshLocation() {
  if (manualCity()) return;
  try {
    const result = await api.locateSelf();
    // Keep a direct answer rather than replace it with a likely proxy exit.
    if (!result.direct && cached()?.direct) return;
    localStorage.setItem(
      "autoLocation",
      JSON.stringify({ ip: result.ip, direct: result.direct, location: toLocation(result) }),
    );
    emit("local");
  } catch (error) {
    log("warn", String(error));
  }
}

export function hostLocation(host: Host): Location | null {
  if (host.lan) return localCity();
  const found = host.location;
  // Cities in the table have a short code to label the map with.
  return found && (CITIES.find((c) => c.name === found.name) ?? found);
}

/** The two ends of a transfer, in the direction the data moves. */
export function transferRoute(host: Host, direction: "upload" | "download"): [string, string] {
  const here = localCity().code;
  const there = hostLocation(host)?.code;
  // Two equal city codes would say nothing.
  const ends: [string, string] = there && there !== here ? [here, there] : ["本机", host.name];
  return direction === "upload" ? ends : [ends[1], ends[0]];
}

const locating = new Set<string>();

/** Looks up every host whose address has not been placed yet. */
export async function locateHosts() {
  for (const host of [...store.hosts]) {
    if (host.locatedAddress === host.address || locating.has(host.id)) continue;
    locating.add(host.id);
    try {
      const updated = await api.locateHost(host.id);
      // The list may have been reloaded while waiting.
      store.hosts = store.hosts.map((h) => (h.id === updated.id ? updated : h));
      emit("hosts");
      emit("active");
    } catch (error) {
      log("warn", `${host.name} ${error}`);
    } finally {
      locating.delete(host.id);
    }
  }
}

/** An empty code switches back to automatic location. */
export function setLocalCity(code: string) {
  if (code) localStorage.setItem("localCity", code);
  else localStorage.removeItem("localCity");
  emit("local");
  void refreshLocation();
}

export const chosenCityCode = () => manualCity()?.code ?? "";
