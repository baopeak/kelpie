import { describe, expect, it, vi } from "vitest";

vi.mock("./store", () => ({ store: { state: { settings: { hideIdentity: false } } } }));

import { store } from "./store";
import { Identity, maskEmail, maskIdentityText, maskName, maskSshTarget, shownEmail, shownName, shownSshTarget } from "./identity-mask";

const hidden = (on: boolean) => {
  (store.state.settings as { hideIdentity: boolean }).hideIdentity = on;
};

describe("identity masking", () => {
  it("masks an email but keeps its first characters and last domain label", () => {
    expect(maskEmail("bao.peak@gmail.com")).toBe("b•••@g•••.com");
    expect(maskEmail("work+alerts@mail.example.co.uk")).toBe("w•••@m•••.uk");
  });

  it("uses the first unicode character, not a UTF-16 fragment", () => {
    expect(maskEmail("üser@example.com")).toBe("ü•••@e•••.com");
    expect(maskName("🙂person")).toBe("🙂•••");
  });

  it("treats a value that is not email-shaped as a name", () => {
    expect(maskEmail("baopeak")).toBe("b•••");
    expect(maskEmail("not-an-email@localhost")).toBe("n•••");
    expect(maskName("")).toBe("");
  });

  it("masks emails inside free text and leaves the rest alone", () => {
    expect(maskIdentityText("Owner: bao.peak@gmail.com, backup: ops+tags@mail.example.co.uk.")).toBe("Owner: b•••@g•••.com, backup: o•••@m•••.uk.");
    expect(maskIdentityText("no identity here")).toBe("no identity here");
  });

  it("masks SSH users without touching host names", () => {
    expect(maskSshTarget("baopeak@example.com:2222")).toBe("b•••@example.com:2222");
    expect(maskSshTarget("deploy@jump.example.com,root@server")).toBe("d•••@jump.example.com,r•••@server");
    expect(maskSshTarget("server")).toBe("server");
  });

  it("shown values follow the setting without changing the input", () => {
    hidden(false);
    expect(shownEmail("bao.peak@gmail.com")).toBe("bao.peak@gmail.com");
    expect(shownName("baopeak")).toBe("baopeak");
    hidden(true);
    expect(shownEmail("bao.peak@gmail.com")).toBe("b•••@g•••.com");
    expect(shownName("baopeak")).toBe("b•••");
    expect(shownSshTarget("baopeak@example.com")).toBe("b•••@example.com");
    hidden(false);
    expect(shownSshTarget("baopeak@example.com")).toBe("baopeak@example.com");
  });

  it("Identity returns a reactive reader for the requested kind", () => {
    hidden(true);
    const email = Identity({ value: "bao.peak@gmail.com", kind: "email" }) as unknown as () => string;
    const name = Identity({ value: "baopeak", kind: "name" }) as unknown as () => string;
    expect(email()).toBe("b•••@g•••.com");
    expect(name()).toBe("b•••");
    hidden(false);
    expect(email()).toBe("bao.peak@gmail.com");
  });
});
