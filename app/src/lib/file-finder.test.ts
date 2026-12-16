import { describe, expect, it } from "vitest";
import { distinguishingSegments, fileKindBadge, formatFileSize, looksLikePathSelection, rankFileHits, sanitizePathQuery } from "./file-finder";

describe("sanitizePathQuery", () => {
  it("normalizes Windows backslashes, quotes, and line numbers", () => {
    expect(
      sanitizePathQuery('"D:\\Works\\ai-affiliate\\content\\items\\261215-pilot-castle-warm\\output\\hedingham-no-chimney.en.mp4"'),
    ).toEqual({
      query: "D:/Works/ai-affiliate/content/items/261215-pilot-castle-warm/output/hedingham-no-chimney.en.mp4",
    });
    expect(sanitizePathQuery("`src\\app.ts:42:7`")).toEqual({ query: "src/app.ts", line: 42 });
    expect(sanitizePathQuery("file:///D:/Works/my%20file.mp4")).toEqual({ query: "D:/Works/my file.mp4" });
  });

  it("stitches multi-line TUI hard-wrapped paths with box borders", () => {
    const wrapped = "│ D:\\Works\\ai-affiliate\\content\\items\\261215-pilot-castle-warm\n│ \\output\\hedingham-no-chimney.en.mp4";
    expect(sanitizePathQuery(wrapped)).toEqual({
      query: "D:/Works/ai-affiliate/content/items/261215-pilot-castle-warm/output/hedingham-no-chimney.en.mp4",
    });
  });
});

describe("distinguishingSegments", () => {
  it("highlights the unique parent folder for duplicate filenames", () => {
    const a = "content/items/261215-pilot-castle-warm/output/hedingham-no-chimney.en.mp4";
    const b = "content/items/261214-old-castle/output/hedingham-no-chimney.en.mp4";
    const c = "src/main.rs";
    const map = distinguishingSegments([a, b, c]);
    expect(map.get(a)).toBe("261215-pilot-castle-warm");
    expect(map.get(b)).toBe("261214-old-castle");
    expect(map.has(c)).toBe(false);
  });
});

describe("rankFileHits", () => {
  it("sorts duplicate basenames newest-first and boosts cwd matches", () => {
    const hits = [
      { path: "content/items/261214-old/output/hedingham-no-chimney.en.mp4", score: 100, mtime: 1000 },
      { path: "content/items/261215-new/output/hedingham-no-chimney.en.mp4", score: 100, mtime: 2000 },
    ];
    const ranked = rankFileHits(hits, { query: "hedingham-no-chimney.en.mp4" });
    expect(ranked[0].path).toContain("261215-new");

    const cwdRanked = rankFileHits(hits, { query: "hedingham-no-chimney.en.mp4", cwdRel: "content/items/261214-old" });
    expect(cwdRanked[0].path).toContain("261214-old");
  });
});

describe("formatFileSize and fileKindBadge", () => {
  it("formats sizes and assigns media/office/db badges", () => {
    expect(formatFileSize(512)).toBe("512 B");
    expect(formatFileSize(2048)).toBe("2.0 KB");
    expect(formatFileSize(5 * 1024 * 1024)).toBe("5.0 MB");
    expect(fileKindBadge("output/hedingham-no-chimney.en.mp4")).toBe("Video");
    expect(fileKindBadge("output/hedingham-no-chimney.en.srt")).toBe("Sub");
    expect(fileKindBadge("archive.tar.gz")).toBe("Archive");
    expect(fileKindBadge("data.sqlite")).toBe("SQLite");
    expect(fileKindBadge("report.xlsx")).toBe("Excel");
    expect(fileKindBadge("brief.docx")).toBe("Word");
    expect(looksLikePathSelection("content\\items\\a\\out.mp4")).toBe(true);
    expect(looksLikePathSelection("just a sentence with words")).toBe(false);
  });
});
