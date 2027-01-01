import { describe, expect, it } from "vitest";
import { formatTimeLeft } from "./i18n";

const H = 3_600_000;

describe("formatTimeLeft", () => {
  it("says days and hours, as the short form beside it does", () => {
    expect(formatTimeLeft(3 * H + 8 * 60_000)).toBe("3 h 8 min");
    expect(formatTimeLeft(47 * H)).toBe("47 h");
    expect(formatTimeLeft(5 * 24 * H + 15 * H + 20 * 60_000)).toBe("5 days 15 h");
    expect(formatTimeLeft(3 * 24 * H)).toBe("3 days");
  });
});
