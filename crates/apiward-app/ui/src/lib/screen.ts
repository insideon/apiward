// Pure decisions for what the window shows. No DOM, no storage.
import { routeOf, type Route } from "./format";

/**
 * Whether a route sent to the window (a notification click) replaces the
 * Welcome screen. Only a key's page does; opening the window from the menu
 * (`#/keys`, `#/settings`) leaves Welcome in place.
 */
export function overridesWelcome(hash: string): boolean {
  return routeOf(hash).page === "key";
}

/**
 * `welcomed` is `null` until `get_welcome` answers; nothing is shown until
 * then, unless a key route has already arrived.
 */
export function screenOf(welcomed: boolean | null, keyRouted: boolean): "wait" | "welcome" | "app" {
  if (keyRouted) return "app";
  if (welcomed === null) return "wait";
  return welcomed ? "app" : "welcome";
}

/** Whether the Problem screen takes the page area. Settings stays usable. */
export function showsProblem(problem: string | null, route: Route): boolean {
  return problem !== null && route.page !== "settings";
}

/**
 * Whether the page reloads when the window regains focus. Only pages that just
 * show data: reloading a form or an open dialog would throw away what was typed.
 */
export function reloadsOnFocus(route: Route): boolean {
  return route.page === "keys" || route.page === "key" || route.page === "log";
}
