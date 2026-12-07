import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

const api = await import("./api");

// Tauri maps snake_case Rust arguments to camelCase; a wrong key fails only at runtime.
describe("command argument keys", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue(undefined);
  });

  it("add_key", async () => {
    await api.addKey({
      service: "openai",
      label: "prod",
      secret: "s",
      issuedAt: "2026-12-04",
      expiresAt: null,
      memo: "",
    });
    expect(invoke).toHaveBeenCalledWith("add_key", {
      service: "openai",
      label: "prod",
      secret: "s",
      issuedAt: "2026-12-04",
      expiresAt: null,
      memo: "",
    });
  });

  it("rotate_key", async () => {
    await api.rotateKey("openai/prod", "s", "2027-01-01");
    expect(invoke).toHaveBeenCalledWith("rotate_key", {
      name: "openai/prod",
      secret: "s",
      expiresAt: "2027-01-01",
    });
  });

  it("edit_key", async () => {
    await api.editKey("openai/prod", { issuedAt: null, expiresAt: { set: "2027-01-01" }, memo: "m" });
    expect(invoke).toHaveBeenCalledWith("edit_key", {
      name: "openai/prod",
      issuedAt: null,
      expiresAt: { set: "2027-01-01" },
      memo: "m",
    });
  });

  it("the other form commands", async () => {
    await api.removeKey("openai/prod");
    await api.cleanEnv(["/p"], "openai");
    await api.linkPreview("/p", "openai");
    await api.linkProject("openai/prod", "/p");
    await api.pickProjectFolder();
    expect(invoke.mock.calls).toEqual([
      ["remove_key", { name: "openai/prod" }],
      ["clean_env", { projects: ["/p"], service: "openai" }],
      ["link_preview", { project: "/p", service: "openai" }],
      ["link_project", { name: "openai/prod", project: "/p" }],
      ["pick_project_folder"],
    ]);
  });

  it("settings commands", async () => {
    const settings = {
      notify: { expiry: true, rejected: true, rate_limit: false, unusual: true },
      auto_check: true,
    };
    await api.setSettings(settings);
    await api.setLaunchAtLogin(true);
    await api.getLaunchAtLogin();
    await api.getWelcome();
    await api.setWelcomed();
    expect(invoke.mock.calls).toEqual([
      ["set_settings", { settings }],
      ["set_launch_at_login", { on: true }],
      ["get_launch_at_login"],
      ["get_welcome"],
      ["set_welcomed"],
    ]);
  });
});
