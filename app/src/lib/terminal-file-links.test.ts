import { describe, expect, it } from "vitest";
import { type Cell, fileLinksAt, linkOpenHint, rowsText } from "./terminal-file-links";

describe("linkOpenHint", () => {
  it("names the key that opens a link on each platform", () => {
    expect(linkOpenHint(false)).toBe("Ctrl+click to open");
    expect(linkOpenHint(true)).toBe("⌘+click to open");
  });
});

const row = (text: string, cols = text.length): Cell[] => [...text.padEnd(cols)].map((chars) => ({ chars, width: 1 }));

describe("rowsText", () => {
  it("skips the second cell of a wide character and keeps columns", () => {
    const cells: Cell[] = [{ chars: "中", width: 2 }, { chars: "", width: 0 }, { chars: "a", width: 1 }, { chars: "", width: 1 }];
    const { text, at } = rowsText([cells]);
    expect(text).toBe("中a ");
    expect(at.map((p) => p.col)).toEqual([0, 2, 3]);
  });
});

describe("fileLinksAt", () => {
  it("places a link on its row with 1-based inclusive columns", () => {
    const [link] = fileLinksAt([row("see src/a.ts:42 ok")], 5, 5);
    expect(link.ref).toEqual({ path: "src/a.ts", line: 42 });
    expect(link.start).toEqual({ x: 5, y: 5 });
    expect(link.end).toEqual({ x: 15, y: 5 });
  });

  it("finds a path the terminal wrapped onto the next row, on both rows", () => {
    const rows = [row("open app/src/compo", 18), row("nents/x.tsx now", 18)];
    for (const y of [1, 2]) {
      const [link] = fileLinksAt(rows, 1, y);
      expect(link.ref.path).toBe("app/src/components/x.tsx");
      expect(link.start).toEqual({ x: 6, y: 1 });
      expect(link.end).toEqual({ x: 11, y: 2 });
    }
  });

  it("gives only the links that touch the asked row", () => {
    const rows = [row("a.py", 10), row("b.rs", 10)];
    expect(fileLinksAt(rows, 1, 2).map((l) => l.ref.path)).toEqual(["b.rs"]);
  });

  it("marks a folder candidate without deciding it", () => {
    const [link] = fileLinksAt([row("cd output/build/ now")], 1, 1);
    expect(link.ref.path).toBe("output/build/");
    expect(link.maybeDir).toBe(true);
  });

  it("does not mark a file of the same shape", () => {
    const [link] = fileLinksAt([row("see output/build/log.txt")], 1, 1);
    expect(link.maybeDir).toBeUndefined();
  });

  it("stitches a long Windows path hard-wrapped across TUI box rows", () => {
    const r0 = row("│ Saved D:\\Works\\ai-affiliate\\content\\items\\261215-pilot-castle-warm   │", 72);
    const r1 = row("│ \\output\\hedingham-no-chimney.en.mp4                                  │", 72);
    for (const y of [1, 2]) {
      const [link] = fileLinksAt([r0, r1], 1, y, [true]);
      expect(link.ref.path).toBe(
        "D:\\Works\\ai-affiliate\\content\\items\\261215-pilot-castle-warm\\output\\hedingham-no-chimney.en.mp4",
      );
      expect(link.start.y).toBe(1);
      expect(link.end.y).toBe(2);
    }
  });
});

describe("fileLinkProvider folder probes", () => {
  // A minimal terminal stand-in: the provider only reads the active buffer's lines and cols.
  const termOf = (rows: string[], cols: number) => {
    const lines = rows.map((r) => ({
      length: cols,
      getCell: (i: number) => ({ getChars: () => r.padEnd(cols)[i], getWidth: () => 1 }),
    }));
    return { cols, buffer: { active: { getLine: (y: number) => lines[y] } } } as never;
  };
  const linksOf = async (term: never, y: number, probe?: (cs: string[]) => Promise<(unknown | null)[]>) => {
    const { fileLinkProvider } = await import("./terminal-file-links");
    const provider = fileLinkProvider(term, { activate: () => {}, hover: () => {}, probe });
    return new Promise<unknown>((resolve) => provider.provideLinks(y, (links) => resolve(links ?? [])));
  };

  it("keeps a folder candidate off the links until the probe confirms it", async () => {
    const term = termOf(["open src/a.ts or output/build/"], 40);
    const without = (await linksOf(term, 1)) as { text: string }[];
    expect(without.map((l) => l.text)).toEqual(["src/a.ts"]);
    const probed = (await linksOf(term, 1, async () => [{ rel: "output/build", is_dir: true }])) as { text: string }[];
    expect(probed.map((l) => l.text)).toEqual(["src/a.ts", "output/build/"]);
  });

  it("never makes a folder candidate a link when the probe fails", async () => {
    const term = termOf(["mkdir output/build"], 40);
    const probed = (await linksOf(term, 1, async () => { throw new Error("no host"); })) as unknown[];
    expect(probed).toEqual([]);
  });

  it("probes at most ten folder candidates of a line", async () => {
    const term = termOf([Array.from({ length: 12 }, (_, i) => `d${i}/x/`).join(" ")], 200);
    let asked: string[] = [];
    await linksOf(term, 1, async (cs) => {
      asked = cs;
      return cs.map(() => null);
    });
    expect(asked.length).toBe(10);
  });
});
