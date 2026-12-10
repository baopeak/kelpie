// Guard rail: account-shaped values must not reach the interface raw while the display
// masking feature exists. Narrow on purpose to `.email` and `.login`; `.user` and `author`
// are too common for a readable line scan.
import { describe, expect, it } from "vitest";

const sources = import.meta.glob("../components/**/*.tsx", { query: "?raw", import: "default", eager: true });

/** Non-display uses, comparisons and fields carrying the masking class. Keep exact and small. */
const ALLOWED = [
  /integration-settings\.tsx:.*integrations\(\)\.jira\?\.email/,
  /integration-settings\.tsx:.*jiraSite\(\)\.email/,
  /integration-settings\.tsx:.*identity-mask/,
];

describe("identity display guard", () => {
  it("components do not render .email or .login without the mask helper", () => {
    const bad: string[] = [];
    for (const [file, source] of Object.entries(sources)) {
      source.split("\n").forEach((line, i) => {
        if (!/\.(email|login)\b/.test(line)) return;
        if (/shownEmail|maskEmail|maskIdentityText|<Identity\b/.test(line)) return;
        const at = `${file.replace("../components/", "")}:${i + 1}: ${line.trim()}`;
        if (ALLOWED.some((r) => r.test(at))) return;
        // A property read in logic is not enough to flag a line; the scan is for JSX/text interpolation.
        if (!/\{[^{}]*\.(email|login)\b/.test(line)) return;
        bad.push(at);
      });
    }
    expect(bad).toEqual([]);
  });
});
