import { describe, expect, it } from "vitest";
import { overridesWelcome, reloadsOnFocus, screenOf, showsProblem } from "./screen";
import { routeOf } from "./format";

describe("overridesWelcome", () => {
  it("is true only for a key's page", () => {
    expect(overridesWelcome("#/keys/openai%2Fprod")).toBe(true);
    expect(overridesWelcome("#/keys")).toBe(false);
    expect(overridesWelcome("#/settings")).toBe(false);
    expect(overridesWelcome("#/log")).toBe(false);
    expect(overridesWelcome("#/add")).toBe(false);
    expect(overridesWelcome("")).toBe(false);
  });
});

describe("screenOf", () => {
  it("waits for get_welcome before showing anything", () => {
    expect(screenOf(null, false)).toBe("wait");
  });
  it("shows Welcome until the user is welcomed", () => {
    expect(screenOf(false, false)).toBe("welcome");
    expect(screenOf(true, false)).toBe("app");
  });
  it("lets a key route win over Welcome, even before get_welcome answers", () => {
    expect(screenOf(false, true)).toBe("app");
    expect(screenOf(null, true)).toBe("app");
  });
});

describe("showsProblem", () => {
  it("keeps Settings usable while the daemon has a problem", () => {
    expect(showsProblem("down", routeOf("#/settings"))).toBe(false);
    expect(showsProblem("down", routeOf("#/keys"))).toBe(true);
    expect(showsProblem("down", routeOf("#/log"))).toBe(true);
    expect(showsProblem("down", routeOf("#/keys/a%2Fb"))).toBe(true);
    expect(showsProblem(null, routeOf("#/keys"))).toBe(false);
  });
});

describe("reloadsOnFocus", () => {
  it("reloads pages that only show data, never forms or open dialogs", () => {
    expect(reloadsOnFocus(routeOf("#/keys"))).toBe(true);
    expect(reloadsOnFocus(routeOf("#/keys/a%2Fb"))).toBe(true);
    expect(reloadsOnFocus(routeOf("#/log"))).toBe(true);
    expect(reloadsOnFocus(routeOf("#/add"))).toBe(false);
    expect(reloadsOnFocus(routeOf("#/settings"))).toBe(false);
    expect(reloadsOnFocus(routeOf("#/keys/a%2Fb/rotate"))).toBe(false);
    expect(reloadsOnFocus(routeOf("#/keys/a%2Fb/edit"))).toBe(false);
    expect(reloadsOnFocus(routeOf("#/keys/a%2Fb/link"))).toBe(false);
    expect(reloadsOnFocus(routeOf("#/keys/a%2Fb/remove"))).toBe(false);
  });
});
