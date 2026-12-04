import { beforeEach, describe, expect, it, vi } from "vitest";

const settings: Record<string, unknown> = {};
const notify = vi.fn();
const setOverlay = vi.fn();
const invoke = vi.fn();

vi.mock("./store", () => ({
  store: {
    state: { settings },
    sessions: {},
    setSettings: (patch: Record<string, unknown>) => Object.assign(settings, patch),
    notify,
    setOverlay,
  },
}));
vi.mock("./i18n", () => ({ t: (text: string, vars: Record<string, string> = {}) => text.replace(/\{(\w+)\}/g, (_, k) => vars[k]) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

const { available, checkForUpdate, installUpdate, refreshOffer } = await import("./updater");

const release = (version: string) => ({ version, current_version: "0.1.8" });

describe("the notice of a new release", () => {
  beforeEach(() => {
    for (const key of Object.keys(settings)) delete settings[key];
    notify.mockClear();
    setOverlay.mockClear();
  });

  it("comes once per release, and its button opens the update dialog", async () => {
    invoke.mockResolvedValue(release("0.1.10"));
    await checkForUpdate();
    await checkForUpdate();
    expect(notify).toHaveBeenCalledTimes(1);
    const [text, action] = notify.mock.calls[0];
    expect(text).toBe("Kelpie 0.1.10 is available");
    action.run();
    expect(setOverlay).toHaveBeenCalledWith("update");
    expect(available()?.version).toBe("0.1.10");

    invoke.mockResolvedValue(release("0.1.11"));
    await checkForUpdate();
    expect(notify).toHaveBeenCalledTimes(2);
  });

  it("does not come back after the app restarts", async () => {
    settings.announcedUpdate = "0.1.10";
    invoke.mockResolvedValue(release("0.1.10"));
    await checkForUpdate();
    expect(notify).not.toHaveBeenCalled();
    expect(available()?.version).toBe("0.1.10");
  });

  it("stays quiet for a skipped release, when there is none, and when the check fails", async () => {
    settings.skippedUpdate = "0.1.10";
    invoke.mockResolvedValue(release("0.1.10"));
    await checkForUpdate();
    invoke.mockResolvedValue(null);
    await checkForUpdate();
    invoke.mockRejectedValue(new Error("offline"));
    await checkForUpdate();
    expect(notify).not.toHaveBeenCalled();
    expect(settings.announcedUpdate).toBeUndefined();
  });

  it("is not needed after a manual check, which opens the dialog itself", async () => {
    invoke.mockResolvedValue(release("0.1.10"));
    await checkForUpdate(true);
    await checkForUpdate();
    expect(notify).not.toHaveBeenCalled();
  });
});

describe("an offer found before a newer release came out", () => {
  beforeEach(() => {
    for (const key of Object.keys(settings)) delete settings[key];
    notify.mockClear();
    invoke.mockReset();
  });

  it("shows the newest release when the update dialog opens, without a notice", async () => {
    invoke.mockResolvedValue(release("0.1.9"));
    await checkForUpdate();
    notify.mockClear();
    invoke.mockResolvedValue(release("0.1.10"));
    await refreshOffer();
    expect(available()?.version).toBe("0.1.10");
    expect(notify).not.toHaveBeenCalled();
  });

  it("installs the newest release: it checks again before installing", async () => {
    invoke.mockResolvedValueOnce(release("0.1.9"));
    await checkForUpdate();
    invoke.mockImplementation(async (cmd: string) => (cmd === "update_check" ? release("0.1.10") : undefined));
    await installUpdate();
    expect(invoke.mock.calls.slice(-2).map((c) => c[0])).toEqual(["update_check", "update_install"]);
    expect(available()?.version).toBe("0.1.10");
  });

  it("still installs the earlier find when the check fails", async () => {
    invoke.mockResolvedValueOnce(release("0.1.9"));
    await checkForUpdate();
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "update_check") throw new Error("offline");
    });
    await installUpdate();
    expect(invoke.mock.calls.at(-1)?.[0]).toBe("update_install");
    expect(available()?.version).toBe("0.1.9");
  });
});
