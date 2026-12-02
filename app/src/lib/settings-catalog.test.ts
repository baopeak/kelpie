import { describe, expect, it } from "vitest";
import { catalogEntry } from "./settings-catalog";

const SOURCES = import.meta.glob<string>("../components/**/*.tsx", { query: "?raw", import: "default", eager: true });

describe("settings catalog", () => {
  // A row without its entry throws while the page renders (0.1.34: "default-roster"): the page stays half drawn, Esc never
  // closes it and, with the overlay still set, terminals drop every key.
  it("has an entry for every SettingRow id in the components", () => {
    const ids = new Set<string>();
    for (const source of Object.values(SOURCES)) {
      for (const m of source.matchAll(/<SettingRow\s+id="([^"]+)"/g)) ids.add(m[1]);
    }
    expect(ids.size).toBeGreaterThan(50);
    expect([...ids].filter((id) => !catalogEntry(id))).toEqual([]);
  });
});
