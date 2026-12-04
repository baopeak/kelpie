import { describe, expect, it, vi } from "vitest";
import { clockLeft, lockView, type LockViewInput } from "./lock-view";

vi.mock("./i18n", () => ({ t: (s: string, v?: Record<string, string>) => s.replace(/\{(\w+)\}/g, (_, k) => v?.[k] ?? "") }));

const base: LockViewInput = { face: "desktop", asking: false, connected: true, mayAsk: true, asked: false, windowUntil: null, askedUntil: null, now: 1_000_000, justPaired: false, fingerprint: "3FF5 DFD7 2EE2 2EA5" };
const view = (over: Partial<LockViewInput>) => lockView({ ...base, ...over });

describe("the lock screen", () => {
  it("offers one big button to ask the computer when only it can help, and says where to do it by hand", () => {
    for (const face of ["desktop", "broken"]) {
      const v = view({ face });
      expect(v.main).toEqual({ action: "ask", label: "Ask the computer to allow", primary: true });
      expect(v.manual).toContain("Reset this phone's lock");
      expect(v.title.length).toBeLessThan(45);
      expect(v.text.split(". ").length).toBe(1);
    }
    expect(view({ face: "broken" }).title).toBe("Your computer cannot check this passkey");
  });

  it("without a computer that takes the request, says what to press there instead of offering a button", () => {
    const v = view({ mayAsk: false });
    expect(v.main).toBeNull();
    expect(v.manual).toContain("within five minutes");
  });

  it("while the request waits, says so with the time left and offers Cancel", () => {
    const v = view({ asked: true, askedUntil: base.now + 125_000 });
    expect(v.title).toBe("Waiting for your computer…");
    expect(v.text).toContain("Press Allow in Kelpie on the computer");
    expect(v.countdown).toBe("Asks for 2:05 more.");
    expect(v.main).toEqual({ action: "cancel", label: "Cancel", primary: false });
    expect(v.key).toEqual({ fingerprint: "3FF5 DFD7 2EE2 2EA5", hint: "Allow on the computer only if it shows this same key." });
  });

  it("shows this phone's key only while a request waits, to compare with the computer's", () => {
    expect(view({}).key).toBeNull();
    expect(view({ face: "enrol" }).key).toBeNull();
    expect(view({ face: "unlock", asked: true, askedUntil: base.now + 1000 }).key?.fingerprint).toBe("3FF5 DFD7 2EE2 2EA5");
    expect(view({ asked: true, askedUntil: base.now + 1000, fingerprint: null }).key).toBeNull();
  });

  it("once the computer allows it, goes to Face ID with the window's countdown", () => {
    const v = view({ face: "enrol", windowUntil: base.now + 299_400 });
    expect(v.main?.action).toBe("go");
    expect(v.main?.label).toBe("Set up Face ID");
    expect(v.countdown).toBe("5:00 left to set it up");
    expect(view({ face: "enrol", windowUntil: base.now - 5 }).countdown).toBe("0:00 left to set it up");
  });

  it("right after pairing, setting up the passkey is the pairing's second step, also when the computer must allow it first", () => {
    const enrol = view({ face: "enrol", justPaired: true });
    expect([enrol.step, enrol.title]).toEqual(["Step 2 of 2", "Protect this phone with Face ID"]);
    const desktop = view({ justPaired: true });
    expect([desktop.step, desktop.title, desktop.main?.action]).toEqual(["Step 2 of 2", "Protect this phone with Face ID", "ask"]);
    expect(view({ face: "enrol" }).step).toBeNull();
  });

  it("keeps the passkey unlock as the main button, with asking the computer as a quieter second way", () => {
    const v = view({ face: "unlock" });
    expect(v.main).toEqual({ action: "go", label: "Unlock", primary: true });
    expect(v.second?.action).toBe("ask");
    const waiting = view({ face: "unlock", asked: true, askedUntil: base.now + 60_000 });
    expect(waiting.main?.action).toBe("go");
    expect(waiting.second?.action).toBe("cancel");
    expect(waiting.countdown).toContain("1:00");
    expect(view({ face: "unlock", mayAsk: false }).second).toBeNull();
  });

  it("always has a way out: pair again, and Reconnect while not connected", () => {
    for (const face of ["unknown", "enrol", "unlock", "desktop", "broken", "closed", "no_name"]) {
      expect(view({ face }).repair, face).toBe(true);
      expect(view({ face, connected: false }).reconnect, face).toBe(true);
      expect(view({ face }).reconnect, face).toBe(false);
    }
  });

  it("says a ceremony or request is under way on its button", () => {
    expect(view({ asking: true }).main?.label).toBe("Asking…");
    expect(view({ face: "enrol", asking: true }).main?.label).toBe("Asking…");
  });
});

describe("clockLeft", () => {
  it("rounds up to whole seconds and stops at zero", () => {
    expect(clockLeft(600_000)).toBe("10:00");
    expect(clockLeft(59_001)).toBe("1:00");
    expect(clockLeft(1)).toBe("0:01");
    expect(clockLeft(-3000)).toBe("0:00");
  });
});
