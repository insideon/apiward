// Pure helpers for the key forms. No DOM, no storage, and never a key value.
import type { ExpiryEdit } from "./api";

/** The services apiward knows (Rust's built-in list), with display names. */
export const BUILTIN_SERVICES: readonly { id: string; label: string }[] = [
  { id: "openai", label: "OpenAI" },
  { id: "anthropic", label: "Anthropic" },
  { id: "github", label: "GitHub" },
  { id: "stripe", label: "Stripe" },
  { id: "slack", label: "Slack" },
];

export function isBuiltinService(service: string): boolean {
  return BUILTIN_SERVICES.some((s) => s.id === service);
}

/** `service/label`, the key's name. */
export function keyName(service: string, label: string): string {
  return `${service}/${label}`;
}

/** The part of a key name before "/". */
export function serviceOf(name: string): string {
  const i = name.indexOf("/");
  return i < 0 ? name : name.slice(0, i);
}

/**
 * Rust's name rule for one part: 1 to 64 characters of a-z, 0-9, - and _,
 * starting with a letter or digit. Rust checks again; this only gives early feedback.
 */
export function validLabel(label: string): boolean {
  return /^[a-z0-9][a-z0-9_-]{0,63}$/.test(label);
}

/** A date input's value as `YYYY-MM-DD`, or null when empty or malformed. */
export function parseDateInput(value: string): string | null {
  return /^\d{4}-\d{2}-\d{2}$/.test(value) ? value : null;
}

/** Today's local calendar date for a date input. */
export function todayInput(now: Date = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())}`;
}

/** What the edit dialog does to the expiry date. An empty date field keeps it. */
export function expiryEdit(current: string | null, noExpiry: boolean, value: string): ExpiryEdit {
  if (noExpiry) return current === null ? "keep" : "clear";
  const date = parseDateInput(value);
  if (date === null || date === current) return "keep";
  return { set: date };
}

/** Core's CONTAINER_HOST: a Lerd project's `.env` points here instead of 127.0.0.1. */
const CONTAINER_HOST = "host.containers.internal";

export function mentionsContainerHost(lines: readonly string[]): boolean {
  return lines.some((l) => l.includes(CONTAINER_HOST));
}
