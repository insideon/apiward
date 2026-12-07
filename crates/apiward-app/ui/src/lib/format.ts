// Pure helpers for the window: labels, routes, sorting. No DOM, no storage.
import type { CallRecord, HistoryEvent, KeyStats, KeyView } from "./api";

function plural(n: number, unit: string): string {
  return `${n} ${unit}${n === 1 ? "" : "s"}`;
}

/** Days until (positive) or since (negative) a date. */
export function daysLabel(days: number): string {
  if (days === 0) return "today";
  if (days > 0) return `in ${plural(days, "day")}`;
  return `${plural(-days, "day")} ago`;
}

/** Age in the largest whole unit: years, months (30 days) or days. */
export function ageLabel(days: number): string {
  if (days >= 365) return plural(Math.floor(days / 365), "year");
  if (days >= 30) return plural(Math.floor(days / 30), "month");
  if (days <= 0) return "today";
  return plural(days, "day");
}

// ---- Routes ----------------------------------------------------------------

export type KeyAction = "rotate" | "link" | "edit" | "remove";

export type Route =
  | { page: "keys" }
  | { page: "log" }
  | { page: "settings" }
  | { page: "add" }
  | { page: "key"; name: string }
  | { page: KeyAction; name: string };

const ACTIONS: readonly string[] = ["rotate", "link", "edit", "remove"];
const LIST: Route = { page: "keys" };

/** Parses a location hash. Anything unknown or malformed is the key list. */
export function routeOf(hash: string): Route {
  const parts = hash.replace(/^#\/?/, "").split("/");
  const [top, encoded, action, ...rest] = parts;
  if (rest.length > 0) return LIST;
  switch (top) {
    case "log":
    case "settings":
    case "add":
      return encoded === undefined ? { page: top } : LIST;
    case "keys": {
      if (encoded === undefined || encoded === "") return LIST;
      let name: string;
      try {
        name = decodeURIComponent(encoded);
      } catch {
        return LIST;
      }
      if (action === undefined) return { page: "key", name };
      if (ACTIONS.includes(action)) return { page: action as KeyAction, name };
      return LIST;
    }
    default:
      return LIST;
  }
}

/** `#/keys/{name}` or `#/keys/{name}/{action}`, name encoded like the Rust side. */
export function keyHref(name: string, action?: KeyAction): string {
  const base = `#/keys/${encodeURIComponent(name)}`;
  return action ? `${base}/${action}` : base;
}

// ---- Status ----------------------------------------------------------------

export type Tone = "danger" | "warn" | "ok" | "neutral";

export interface Badge {
  text: string;
  tone: Tone;
}

/**
 * The badge for a key. A rotated key whose old key is not yet revoked shows
 * "Revoke old key" unless it is rejected or expired; pass `oldKey: false`
 * where a banner already says so.
 */
export function badgeOf(k: KeyView, opts: { oldKey?: boolean } = {}): Badge {
  const s = k.status.kind;
  if (s === "rejected") return { text: "Rejected", tone: "danger" };
  if (s === "expired") return { text: "Expired", tone: "danger" };
  if (k.old_key_pending && opts.oldKey !== false) return { text: "Revoke old key", tone: "warn" };
  switch (s) {
    case "expiring_soon":
      return { text: "Expires soon", tone: "warn" };
    case "check_failed":
      return { text: "Check failed", tone: "warn" };
    case "ok":
      return { text: "OK", tone: "ok" };
    case "unchecked":
      return { text: "Not checked", tone: "neutral" };
  }
}

/** Lower is more urgent; used to sort by status. */
function severity(k: KeyView): number {
  const s = k.status.kind;
  if (s === "rejected") return 0;
  if (s === "expired") return 1;
  if (k.old_key_pending) return 2;
  switch (s) {
    case "expiring_soon":
      return 3;
    case "check_failed":
      return 4;
    case "unchecked":
      return 5;
    case "ok":
      return 6;
  }
}

// ---- Dates -----------------------------------------------------------------

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function pad(n: number): string {
  return String(n).padStart(2, "0");
}

function sameDay(a: Date, b: Date): boolean {
  return (
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate()
  );
}

/** Local `HH:MM`. */
export function clock(d: Date): string {
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** "Dec 4", with the year when it is not this year's. */
export function shortDate(d: Date, now: Date = new Date()): string {
  const base = `${MONTHS[d.getMonth()]} ${d.getDate()}`;
  return d.getFullYear() === now.getFullYear() ? base : `${base}, ${d.getFullYear()}`;
}

/** "today 09:12", "yesterday 23:05", "Nov 20" or "never". */
export function lastCheckLabel(iso: string | null, now: Date = new Date()): string {
  if (!iso) return "never";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "never";
  if (sameDay(d, now)) return `today ${clock(d)}`;
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (sameDay(d, yesterday)) return `yesterday ${clock(d)}`;
  return shortDate(d, now);
}

/** Local `YYYY-MM-DD HH:MM:SS` for the call log. */
export function localTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return (
    `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ` +
    `${clock(d)}:${pad(d.getSeconds())}`
  );
}

// ---- Paths and calls -------------------------------------------------------

/** The last path segment. */
export function folderName(path: string): string {
  const trimmed = path.replace(/\/+$/, "");
  if (trimmed === "") return path;
  return trimmed.slice(trimmed.lastIndexOf("/") + 1);
}

/** `/Users/{me}/…` shown as `~/…`. */
export function shortPath(path: string): string {
  return path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");
}

/** The HTTP status, marked when the proxy refused the request itself. */
export function callStatusLabel(c: CallRecord): string {
  return c.refused ? `${c.status} (blocked)` : String(c.status);
}

const HISTORY_KINDS: Record<HistoryEvent["kind"], string> = {
  added: "Added",
  rotated: "Rotated",
  checked: "Checked",
  old_key_revoked: "Old key revoked",
  edited: "Edited",
  token_issued: "Linked",
  token_revoked: "Unlinked",
};

/** The kind's name, and the detail when it says more than the name. */
export function historyLabel(e: HistoryEvent): { kind: string; detail: string } {
  const kind = HISTORY_KINDS[e.kind] ?? e.kind;
  const detail = e.detail.trim().toLowerCase() === kind.toLowerCase() ? "" : e.detail;
  return { kind, detail };
}

// ---- Key list ----------------------------------------------------------------

export type SortColumn =
  | "name"
  | "service"
  | "status"
  | "expires"
  | "age"
  | "projects"
  | "last_check";
export type SortDir = "asc" | "desc";

/** Keys whose name contains `query`, ignoring case. */
export function filterKeys(keys: KeyView[], query: string): KeyView[] {
  const q = query.trim().toLowerCase();
  if (q === "") return keys;
  return keys.filter((k) => k.name.toLowerCase().includes(q));
}

function compareBy(col: SortColumn, a: KeyView, b: KeyView): number {
  switch (col) {
    case "name":
      return a.name.localeCompare(b.name);
    case "service":
      return a.service.localeCompare(b.service);
    case "status":
      return severity(a) - severity(b);
    case "expires":
      return (a.days_left ?? 0) - (b.days_left ?? 0);
    case "age":
      return a.age_days - b.age_days;
    case "projects":
      return a.projects - b.projects;
    case "last_check":
      return (a.last_check ?? "").localeCompare(b.last_check ?? "");
  }
}

/**
 * A sorted copy. Ties fall back to the name. Keys without an expiry (or never
 * checked) stay last in both directions.
 */
export function sortKeys(keys: KeyView[], col: SortColumn, dir: SortDir): KeyView[] {
  const sign = dir === "asc" ? 1 : -1;
  const missing = (k: KeyView) =>
    (col === "expires" && k.days_left === null) || (col === "last_check" && k.last_check === null);
  return [...keys].sort((a, b) => {
    const ma = missing(a);
    const mb = missing(b);
    if (ma !== mb) return ma ? 1 : -1;
    const c = ma ? 0 : compareBy(col, a, b) * sign;
    return c !== 0 ? c : a.name.localeCompare(b.name);
  });
}

// ---- Stats -----------------------------------------------------------------

/**
 * Calls today across the listed keys, and whether any key is unusually busy
 * (the menu bar's rule: today ≥ 5× the average of the 7 days before, and ≥ 100).
 * Each key's days end with today.
 */
export function callsToday(
  stats: KeyStats[],
  keyNames: string[],
): { calls: number; unusual: boolean } | null {
  const listed = stats.filter((s) => keyNames.includes(s.key));
  if (listed.length === 0) return null;
  let calls = 0;
  let unusual = false;
  for (const s of listed) {
    const last = s.days[s.days.length - 1];
    if (!last) continue;
    calls += last.calls;
    const before = s.days.slice(0, -1).slice(-7);
    const avg = Math.floor(before.reduce((n, d) => n + d.calls, 0) / 7);
    if (last.calls >= 100 && last.calls >= avg * 5) unusual = true;
  }
  return { calls, unusual };
}
