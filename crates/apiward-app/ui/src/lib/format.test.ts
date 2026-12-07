import { describe, expect, it } from "vitest";
import type { CallRecord, KeyStats, KeyView } from "./api";
import {
  ageLabel,
  badgeOf,
  callStatusLabel,
  callsToday,
  daysLabel,
  filterKeys,
  folderName,
  historyLabel,
  keyHref,
  lastCheckLabel,
  routeOf,
  shortPath,
  sortKeys,
} from "./format";

function view(over: Partial<KeyView>): KeyView {
  return {
    name: "openai/prod",
    service: "openai",
    status: { kind: "ok" },
    days_left: null,
    age_days: 10,
    projects: 0,
    last_check: null,
    old_key_pending: false,
    hint: "7f3a",
    ...over,
  };
}

describe("daysLabel", () => {
  it("labels future, today and past", () => {
    expect(daysLabel(3)).toBe("in 3 days");
    expect(daysLabel(1)).toBe("in 1 day");
    expect(daysLabel(0)).toBe("today");
    expect(daysLabel(-1)).toBe("1 day ago");
    expect(daysLabel(-2)).toBe("2 days ago");
  });
});

describe("ageLabel", () => {
  it("uses the largest whole unit", () => {
    expect(ageLabel(400)).toBe("1 year");
    expect(ageLabel(800)).toBe("2 years");
    expect(ageLabel(45)).toBe("1 month");
    expect(ageLabel(330)).toBe("11 months");
    expect(ageLabel(3)).toBe("3 days");
    expect(ageLabel(1)).toBe("1 day");
    expect(ageLabel(0)).toBe("today");
  });
});

describe("routeOf", () => {
  it("decodes key names", () => {
    expect(routeOf("#/keys/openai%2Fprod")).toEqual({ page: "key", name: "openai/prod" });
    expect(routeOf("#/keys/openai%2Fprod/rotate")).toEqual({
      page: "rotate",
      name: "openai/prod",
    });
    expect(routeOf("#/keys/openai%2Fprod/link")).toEqual({ page: "link", name: "openai/prod" });
    expect(routeOf("#/keys/openai%2Fprod/edit")).toEqual({ page: "edit", name: "openai/prod" });
    expect(routeOf("#/keys/openai%2Fprod/remove")).toEqual({
      page: "remove",
      name: "openai/prod",
    });
  });

  it("knows the top-level pages", () => {
    expect(routeOf("#/keys")).toEqual({ page: "keys" });
    expect(routeOf("#/log")).toEqual({ page: "log" });
    expect(routeOf("#/settings")).toEqual({ page: "settings" });
    expect(routeOf("#/add")).toEqual({ page: "add" });
  });

  it("falls back to the key list", () => {
    expect(routeOf("")).toEqual({ page: "keys" });
    expect(routeOf("#/nowhere")).toEqual({ page: "keys" });
    expect(routeOf("#/keys/%E0%A4%A")).toEqual({ page: "keys" });
    expect(routeOf("#/keys/a%2Fb/unknown")).toEqual({ page: "keys" });
  });

  it("round-trips with keyHref", () => {
    expect(keyHref("openai/prod")).toBe("#/keys/openai%2Fprod");
    expect(keyHref("openai/prod", "rotate")).toBe("#/keys/openai%2Fprod/rotate");
    expect(routeOf(keyHref("my-svc/a_b", "edit"))).toEqual({ page: "edit", name: "my-svc/a_b" });
  });
});

describe("badgeOf", () => {
  it("maps each status to its text and tone", () => {
    expect(badgeOf(view({ status: { kind: "rejected" } }))).toEqual({
      text: "Rejected",
      tone: "danger",
    });
    expect(badgeOf(view({ status: { kind: "expired" } }))).toEqual({
      text: "Expired",
      tone: "danger",
    });
    expect(badgeOf(view({ status: { kind: "expiring_soon", days: 3 } }))).toEqual({
      text: "Expires soon",
      tone: "warn",
    });
    expect(badgeOf(view({ status: { kind: "check_failed" } }))).toEqual({
      text: "Check failed",
      tone: "warn",
    });
    expect(badgeOf(view({ status: { kind: "ok" } }))).toEqual({ text: "OK", tone: "ok" });
    expect(badgeOf(view({ status: { kind: "unchecked" } }))).toEqual({
      text: "Not checked",
      tone: "neutral",
    });
  });

  it("shows a pending old key unless the key itself is rejected or expired", () => {
    const pending = { old_key_pending: true };
    expect(badgeOf(view({ ...pending, status: { kind: "ok" } }))).toEqual({
      text: "Revoke old key",
      tone: "warn",
    });
    expect(badgeOf(view({ ...pending, status: { kind: "rejected" } })).text).toBe("Rejected");
    expect(badgeOf(view({ ...pending, status: { kind: "expired" } })).text).toBe("Expired");
    // On the detail page the banner says it, so the badge shows the status.
    expect(badgeOf(view({ ...pending, status: { kind: "ok" } }), { oldKey: false }).text).toBe(
      "OK",
    );
  });
});

describe("lastCheckLabel", () => {
  const now = new Date(2026, 11, 4, 15, 0);
  it("says today, yesterday, a date or never", () => {
    expect(lastCheckLabel(null, now)).toBe("never");
    expect(lastCheckLabel(new Date(2026, 11, 4, 9, 12).toISOString(), now)).toBe("today 09:12");
    expect(lastCheckLabel(new Date(2026, 11, 3, 23, 5).toISOString(), now)).toBe(
      "yesterday 23:05",
    );
    expect(lastCheckLabel(new Date(2026, 10, 20, 8, 0).toISOString(), now)).toBe("Nov 20");
    expect(lastCheckLabel(new Date(2025, 10, 20, 8, 0).toISOString(), now)).toBe("Nov 20, 2025");
  });
});

describe("paths", () => {
  it("takes the folder name and shortens the home folder", () => {
    expect(folderName("/Users/me/Projects/shop-api")).toBe("shop-api");
    expect(folderName("/Users/me/Projects/shop-api/")).toBe("shop-api");
    expect(folderName("/")).toBe("/");
    expect(shortPath("/Users/me/Projects/shop-api")).toBe("~/Projects/shop-api");
    expect(shortPath("/opt/work")).toBe("/opt/work");
  });
});

describe("callStatusLabel", () => {
  const rec: CallRecord = {
    at: "2026-12-04T10:41:00Z",
    owner: 501,
    token: "awp_x",
    key: "openai/prod",
    project: "/p",
    method: "GET",
    path: "/v1/models",
    status: 429,
    elapsed_ms: 1,
    refused: false,
  };
  it("marks requests the proxy refused", () => {
    expect(callStatusLabel(rec)).toBe("429");
    expect(callStatusLabel({ ...rec, refused: true })).toBe("429 (blocked)");
  });
});

describe("historyLabel", () => {
  it("names the kind and keeps a detail that adds something", () => {
    expect(historyLabel({ at: "", kind: "added", detail: "added" })).toEqual({
      kind: "Added",
      detail: "",
    });
    expect(historyLabel({ at: "", kind: "checked", detail: "ok" })).toEqual({
      kind: "Checked",
      detail: "ok",
    });
    expect(historyLabel({ at: "", kind: "old_key_revoked", detail: "old key revoked" })).toEqual(
      { kind: "Old key revoked", detail: "" },
    );
    expect(historyLabel({ at: "", kind: "token_issued", detail: "/p/shop" })).toEqual({
      kind: "Linked",
      detail: "/p/shop",
    });
    expect(historyLabel({ at: "", kind: "token_revoked", detail: "" }).kind).toBe("Unlinked");
  });
});

describe("key list", () => {
  const keys = [
    view({ name: "openai/prod", status: { kind: "ok" }, days_left: 30, age_days: 300 }),
    view({ name: "stripe/live", service: "stripe", status: { kind: "rejected" }, age_days: 5 }),
    view({ name: "github/ci", service: "github", status: { kind: "ok" }, old_key_pending: true }),
    view({ name: "slack/bot", service: "slack", status: { kind: "unchecked" }, days_left: 3 }),
  ];

  it("filters by name, ignoring case", () => {
    expect(filterKeys(keys, "OPEN").map((k) => k.name)).toEqual(["openai/prod"]);
    expect(filterKeys(keys, "  ").length).toBe(4);
  });

  it("sorts by status severity, then name", () => {
    expect(sortKeys(keys, "status", "asc").map((k) => k.name)).toEqual([
      "stripe/live",
      "github/ci",
      "slack/bot",
      "openai/prod",
    ]);
  });

  it("sorts by expiry with no expiry last, both directions", () => {
    expect(sortKeys(keys, "expires", "asc").map((k) => k.name)).toEqual([
      "slack/bot",
      "openai/prod",
      "github/ci",
      "stripe/live",
    ]);
    expect(sortKeys(keys, "expires", "desc").map((k) => k.name)[0]).toBe("openai/prod");
  });

  it("sorts by name and age", () => {
    expect(sortKeys(keys, "name", "desc").map((k) => k.name)[0]).toBe("stripe/live");
    expect(sortKeys(keys, "age", "desc").map((k) => k.name)[0]).toBe("openai/prod");
  });

  it("does not change its input", () => {
    const before = keys.map((k) => k.name);
    sortKeys(keys, "name", "desc");
    expect(keys.map((k) => k.name)).toEqual(before);
  });
});

describe("callsToday", () => {
  const day = (calls: number) => ({
    date: "",
    calls,
    rate_limited: 0,
    upstream_rate_limited: 0,
    rate_limited_projects: [],
  });
  // Like the menu bar: each key's days end with today; the average is over
  // the 7 days before it.
  const stats = (key: string, prior: number, today: number): KeyStats => ({
    key,
    days: [...Array(7).fill(0).map(() => day(prior)), day(today)],
  });

  it("adds up today across listed keys", () => {
    const s = [stats("x/a", 100, 300), stats("x/b", 10, 12), stats("x/gone", 10, 999)];
    expect(callsToday(s, ["x/a", "x/b"])).toEqual({ calls: 312, unusual: false });
  });

  it("flags a key at 5x its average and at least 100 calls", () => {
    expect(callsToday([stats("x/a", 100, 300), stats("x/b", 10, 120)], ["x/a", "x/b"])).toEqual({
      calls: 420,
      unusual: true,
    });
    expect(callsToday([stats("x/a", 0, 99)], ["x/a"])).toEqual({ calls: 99, unusual: false });
  });

  it("has nothing to say without stats", () => {
    expect(callsToday([], [])).toBeNull();
  });
});
