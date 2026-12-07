import { describe, expect, it } from "vitest";
import {
  BUILTIN_SERVICES,
  expiryEdit,
  isBuiltinService,
  keyName,
  mentionsContainerHost,
  parseDateInput,
  serviceOf,
  todayInput,
  validLabel,
} from "./forms";

describe("keyName", () => {
  it("joins service and label", () => {
    expect(keyName("openai", "prod")).toBe("openai/prod");
  });
});

describe("validLabel", () => {
  it("mirrors the Rust name rule", () => {
    expect(validLabel("a b")).toBe(false);
    expect(validLabel("")).toBe(false);
    expect(validLabel("Prod")).toBe(false);
    expect(validLabel("-prod")).toBe(false);
    expect(validLabel("_prod")).toBe(false);
    expect(validLabel("a/b")).toBe(false);
    expect(validLabel("a".repeat(65))).toBe(false);
    expect(validLabel("a".repeat(64))).toBe(true);
    expect(validLabel("prod")).toBe(true);
    expect(validLabel("2nd-key_x")).toBe(true);
  });
});

describe("parseDateInput", () => {
  it("is null when empty or malformed", () => {
    expect(parseDateInput("")).toBe(null);
    expect(parseDateInput("2026-1-4")).toBe(null);
    expect(parseDateInput("tomorrow")).toBe(null);
  });
  it("passes a YYYY-MM-DD date through", () => {
    expect(parseDateInput("2026-12-04")).toBe("2026-12-04");
  });
});

describe("todayInput", () => {
  it("is the local calendar date", () => {
    expect(todayInput(new Date(2026, 0, 5, 23, 30))).toBe("2026-01-05");
  });
});

describe("services", () => {
  it("lists the five built-in services", () => {
    expect(BUILTIN_SERVICES.map((s) => s.id)).toEqual(["openai", "anthropic", "github", "stripe", "slack"]);
  });
  it("knows which services are built in", () => {
    expect(isBuiltinService("github")).toBe(true);
    expect(isBuiltinService("acme")).toBe(false);
  });
  it("takes the service from a key name", () => {
    expect(serviceOf("openai/prod")).toBe("openai");
    expect(serviceOf("noslash")).toBe("noslash");
  });
});

describe("expiryEdit", () => {
  it("clears when No expiry date is ticked", () => {
    expect(expiryEdit("2027-01-01", true, "2027-01-01")).toBe("clear");
    expect(expiryEdit(null, true, "")).toBe("keep");
  });
  it("sets a changed date", () => {
    expect(expiryEdit("2027-01-01", false, "2027-02-01")).toEqual({ set: "2027-02-01" });
    expect(expiryEdit(null, false, "2027-02-01")).toEqual({ set: "2027-02-01" });
  });
  it("keeps an unchanged or empty date", () => {
    expect(expiryEdit("2027-01-01", false, "2027-01-01")).toBe("keep");
    expect(expiryEdit("2027-01-01", false, "")).toBe("keep");
  });
});

describe("mentionsContainerHost", () => {
  it("spots the Lerd container host in preview lines", () => {
    expect(mentionsContainerHost(["A=b", "URL=http://host.containers.internal:1/v1"])).toBe(true);
    expect(mentionsContainerHost(["A=b", "URL=http://127.0.0.1:1/v1"])).toBe(false);
  });
});
