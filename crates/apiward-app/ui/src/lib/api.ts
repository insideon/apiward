// Typed wrappers for the app's Rust commands. Errors reject with the
// user-facing message string from Rust.
import { invoke } from "@tauri-apps/api/core";

export type KeyStatus =
  | { kind: "ok" }
  | { kind: "expiring_soon"; days: number }
  | { kind: "expired" }
  | { kind: "rejected" }
  | { kind: "check_failed" }
  | { kind: "unchecked" };

export interface KeyView {
  name: string;
  service: string;
  status: KeyStatus;
  days_left: number | null;
  age_days: number;
  projects: number;
  last_check: string | null;
  old_key_pending: boolean;
  hint: string;
}

export type CheckStatus = "ok" | "invalid" | "error";

export interface CheckRecord {
  at: string;
  status: CheckStatus;
  message: string;
}

export type Usage = { type: "project"; path: string } | { type: "note"; text: string };

export interface HistoryEvent {
  at: string;
  kind:
    | "added"
    | "rotated"
    | "checked"
    | "old_key_revoked"
    | "edited"
    | "token_issued"
    | "token_revoked";
  detail: string;
}

export interface KeyMeta {
  name: string;
  issued_at: string;
  expires_at: string | null;
  memo: string;
  hint: string;
  usages: Usage[];
  history: HistoryEvent[];
  last_check: CheckRecord | null;
  old_key_pending: boolean;
}

export interface TokenBindingView {
  project: string;
  token_prefix: string;
  created_at: string;
}

export interface KeyDetail {
  meta: KeyMeta;
  tokens: TokenBindingView[];
  view: KeyView;
}

export interface CallRecord {
  at: string;
  owner: number;
  token: string;
  key: string;
  project: string;
  method: string;
  path: string;
  status: number;
  elapsed_ms: number;
  refused: boolean;
}

export interface ProjectCount {
  project: string;
  count: number;
}

export interface DayStats {
  date: string;
  calls: number;
  rate_limited: number;
  upstream_rate_limited: number;
  rate_limited_projects: ProjectCount[];
}

export interface KeyStats {
  key: string;
  days: DayStats[];
}

export function listKeys(): Promise<KeyView[]> {
  return invoke<KeyView[]>("list_keys");
}

export function showKey(name: string): Promise<KeyDetail> {
  return invoke<KeyDetail>("show_key", { name });
}

export function callLog(opts: {
  key?: string;
  project?: string;
  limit: number;
}): Promise<CallRecord[]> {
  return invoke<CallRecord[]>("call_log", {
    key: opts.key ?? null,
    project: opts.project ?? null,
    limit: opts.limit,
  });
}

export function stats(days: number): Promise<KeyStats[]> {
  return invoke<KeyStats[]>("stats", { days });
}

export function checkKeys(name?: string): Promise<[string, CheckRecord][]> {
  return invoke<[string, CheckRecord][]>("check_keys", { name: name ?? null });
}

/** Returns false when the project was not linked. */
export function unlinkProject(name: string, project: string): Promise<boolean> {
  return invoke<boolean>("unlink_project", { name, project });
}

export function markOldKeyRevoked(name: string): Promise<void> {
  return invoke<void>("mark_old_key_revoked", { name });
}

// ---- Forms -------------------------------------------------------------------
// Tauri maps the Rust arguments' snake_case names to camelCase (`issued_at` is
// sent as `issuedAt`); api.test.ts pins the keys. The secret is passed straight
// through to `invoke` and never kept here.

/** On the wire: `"keep"`, `"clear"` or `{ set: "YYYY-MM-DD" }`. */
export type ExpiryEdit = "keep" | "clear" | { set: string };

export function addKey(input: {
  service: string;
  label: string;
  secret: string;
  issuedAt: string;
  expiresAt: string | null;
  memo: string;
}): Promise<void> {
  return invoke<void>("add_key", {
    service: input.service,
    label: input.label,
    secret: input.secret,
    issuedAt: input.issuedAt,
    expiresAt: input.expiresAt,
    memo: input.memo,
  });
}

export interface RotateDone {
  /** Projects linked before the rotation; they keep their placeholders. */
  projects: number;
}

export function rotateKey(name: string, secret: string, expiresAt: string | null): Promise<RotateDone> {
  return invoke<RotateDone>("rotate_key", { name, secret, expiresAt });
}

/** `null` leaves a field as it is. */
export function editKey(
  name: string,
  edit: { issuedAt: string | null; expiresAt: ExpiryEdit; memo: string | null },
): Promise<void> {
  return invoke<void>("edit_key", {
    name,
    issuedAt: edit.issuedAt,
    expiresAt: edit.expiresAt,
    memo: edit.memo,
  });
}

/** Returns the projects that were linked to the key. */
export function removeKey(name: string): Promise<string[]> {
  return invoke<string[]>("remove_key", { name });
}

export type CleanResult = [string, { Ok: null } | { Err: string }];

/** Removes the service's two lines from each project's `.env`. */
export function cleanEnv(projects: string[], service: string): Promise<CleanResult[]> {
  return invoke<CleanResult[]>("clean_env", { projects, service });
}

/** The two lines a link would write, token and port hidden. */
export function linkPreview(project: string, service: string): Promise<[string, string]> {
  return invoke<[string, string]>("link_preview", { project, service });
}

export interface LinkDone {
  created: boolean;
}

export function linkProject(name: string, project: string): Promise<LinkDone> {
  return invoke<LinkDone>("link_project", { name, project });
}

/** The native folder picker, run by Rust. `null` when cancelled. */
export function pickProjectFolder(): Promise<string | null> {
  return invoke<string | null>("pick_project_folder");
}

/** Rust opens the built-in service's own key page; the webview passes no URL. */
export function openIssuePage(service: string): Promise<void> {
  return invoke<void>("open_issue_page", { service });
}

export interface NotifySettings {
  expiry: boolean;
  rejected: boolean;
  rate_limit: boolean;
  unusual: boolean;
}

export interface Settings {
  notify: NotifySettings;
  auto_check: boolean;
}

export function getSettings(): Promise<Settings> {
  return invoke<Settings>("get_settings");
}

/** The route last sent with `navigate`, if the page missed it; cleared once read. */
export function takePendingRoute(): Promise<string | null> {
  return invoke<string | null>("take_pending_route");
}

export function setSettings(settings: Settings): Promise<void> {
  return invoke<void>("set_settings", { settings });
}

/** `null` when apiward is not installed; rejects with a message on failure. */
export function getLaunchAtLogin(): Promise<boolean | null> {
  return invoke<boolean | null>("get_launch_at_login");
}

export function setLaunchAtLogin(on: boolean): Promise<void> {
  return invoke<void>("set_launch_at_login", { on });
}

/** True once the first-run screen has been dealt with. */
export function getWelcome(): Promise<boolean> {
  return invoke<boolean>("get_welcome");
}

export function setWelcomed(): Promise<void> {
  return invoke<void>("set_welcomed");
}
