import { describe, expect, it } from "vitest";
import { detectLogLevel, formatHexRows, parseAnsiLine, parseJsonl, stripJsonComments } from "./universal-viewers";

describe("universal-viewers helpers", () => {
  it("strips JSONC comments and trailing commas without breaking strings", () => {
    const raw = `{\n  // comment\n  "url": "https://example.com//keep",\n  /* block */\n  "ok": true,\n}`;
    expect(JSON.parse(stripJsonComments(raw))).toEqual({ url: "https://example.com//keep", ok: true });
  });

  it("parses JSONL into columns and rows while tolerating invalid lines", () => {
    const src = `{"id":1,"name":"Castle"}\n{"id":2,"name":"Bridge","score":9.5}\nnot-json`;
    const table = parseJsonl(src);
    expect(table.columns).toEqual(["id", "name", "score", "_raw"]);
    expect(table.rows).toHaveLength(3);
    expect(table.invalid).toBe(1);
  });

  it("parses ANSI SGR sequences and detects log levels", () => {
    const segs = parseAnsiLine("\x1b[31;1mERROR\x1b[0m failed to open");
    expect(segs).toEqual([
      { text: "ERROR", fg: "#ef4444", bold: true, dim: false, italic: false },
      { text: " failed to open", fg: undefined, bold: false, dim: false, italic: false },
    ]);
    expect(detectLogLevel("\x1b[33mWARN\x1b[0m slow query")).toBe("warn");
    expect(detectLogLevel("INFO ready")).toBe("info");
  });

  it("formats 16-byte hex + ASCII rows accurately", () => {
    const bytes = new Uint8Array([0x48, 0x65, 0x6c, 0x6c, 0x6f, 0x00, 0xff]);
    const rows = formatHexRows(bytes, 16);
    expect(rows).toHaveLength(1);
    expect(rows[0].offset).toBe("00000010");
    expect(rows[0].hex.startsWith("48 65 6c 6c 6f 00 ff")).toBe(true);
    expect(rows[0].ascii).toBe("Hello..");
  });
});
