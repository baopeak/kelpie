import { describe, expect, it } from "vitest";
import { atWord, crumbs, decodeText, editable, fetchFile, fromHere, isWhole, kindOf, namedFiles, notesText, parseDiff, quoted, saveFile, segments, sliceRuns, withEndings, within, type AskFiles } from "./files";
import { highlight } from "./highlight";

describe("what can be tapped", () => {
  it("finds paths with their line, and web addresses, and keeps every character", () => {
    const text = "  Edited app/src/main.ts:42 and D:\\w\\x.pdf, see https://example.com/a.ts.";
    const segs = segments(text, true)!;
    expect(segs.map((s) => s.text).join("")).toBe(text);
    expect(segs.filter((s) => s.path).map((s) => [s.path, s.line])).toEqual([["app/src/main.ts", 42], ["D:\\w\\x.pdf", undefined]]);
    expect(segs.find((s) => s.url)?.url).toBe("https://example.com/a.ts");
  });
  it("gives no paths to a phone that may not open them, and no way to a page of the computer", () => {
    expect(segments("src/a.ts", false)).toBeNull();
    expect(segments("http://localhost:5173/", false)).toBeNull();
    expect(segments("at http://localhost:5173/a", true)![1]).toEqual({ text: "http://localhost:5173/a", local: "http://localhost:5173/a" });
    expect(segments("nothing here", true)).toBeNull();
  });
  it("cuts colour runs where a path begins and ends", () => {
    expect(sliceRuns([[4, "a"], [6, "b"]] as [number, string][], 2, 7)).toEqual([[2, "a"], [3, "b"]]);
  });
});

describe("bringing a file", () => {
  const whole = Uint8Array.from({ length: 25 }, (_, i) => i);
  const computer = (o: { fail?: (n: number) => string | null } = {}) => {
    const asked: number[] = [];
    let n = 0;
    const ask = (async (b: { at: number }) => {
      const code = o.fail?.(n++);
      if (code) return { ok: false, code };
      asked.push(b.at);
      return { ok: true, value: { size: 25, mtime: 7, data: btoa(String.fromCharCode(...whole.subarray(b.at, b.at + 10))) } };
    }) as unknown as AskFiles;
    return { ask, asked };
  };
  const pause = async () => {};
  it("puts the pieces together", async () => {
    const c = computer();
    const r = await fetchFile(c.ask, "a", { pause });
    expect(r.ok && [...r.value.bytes]).toEqual([...whole]);
    expect(c.asked).toEqual([0, 10, 20]);
  });
  it("stops at the most that is wanted, and says so", async () => {
    const r = await fetchFile(computer().ask, "a", { max: 12, pause });
    expect(r.ok && [r.value.bytes.length, r.value.cut]).toEqual([12, true]);
  });
  it("begins again when the file changed, and waits when it asked too often", async () => {
    const c = computer({ fail: (n) => (n === 1 ? "changed" : n === 3 ? "rate_limited" : null) });
    const r = await fetchFile(c.ask, "a", { pause });
    expect(r.ok && [...r.value.bytes]).toEqual([...whole]);
    expect(c.asked).toEqual([0, 0, 10, 20]);
    expect(await fetchFile(computer({ fail: () => "changed" }).ask, "a", { pause })).toMatchObject({ ok: false, code: "changed" });
    expect(await fetchFile(computer({ fail: () => "secret" }).ask, "a", { pause })).toMatchObject({ ok: false, code: "secret" });
  });
  it("an empty file is an empty file", async () => {
    const ask = (async () => ({ ok: true, value: { size: 0, mtime: 1, data: "" } })) as unknown as AskFiles;
    expect(await fetchFile(ask, "a", { pause })).toMatchObject({ ok: true, value: { size: 0, cut: false } });
  });
});

describe("changing a file", () => {
  const bytes = (s: string) => new TextEncoder().encode(s);
  it("edits only what can be written back as it was", () => {
    expect(editable(bytes("\ufeffa\r\nđ"))).toBe("\ufeffa\r\nđ");
    expect(editable(new Uint8Array([0x61, 0xe9]))).toBeNull();
    expect(editable(new Uint8Array([0x61, 0, 0x62]))).toBeNull();
  });
  it("keeps every line's own ending, and gives a new line the usual one", () => {
    const was = "a\r\nb\nc\r\nd\r\n";
    expect(withEndings(was, "a\nb\nc\nd\n")).toBe(was);
    expect(withEndings(was, "a\nb\nnew\nc\nd\n")).toBe("a\r\nb\nnew\r\nc\r\nd\r\n");
    expect(withEndings(was, "a\nd")).toBe("a\r\nd");
    expect(withEndings("", "x\ny")).toBe("x\ny");
    expect(withEndings("one", "one\ntwo\n")).toBe("one\ntwo\n");
  });
  it("takes its own save, whose answer was lost, for no conflict", async () => {
    const there = (text: string) => (async (b: { op: string }) => (b.op === "write" ? { ok: false, code: "changed" } : { ok: true, value: { size: text.length, mtime: 9, data: btoa(text) } })) as unknown as AskFiles;
    const save = (ask: AskFiles) => saveFile(ask, "a", bytes("mine"), 1, false, () => "");
    expect(await save(there("mine"))).toEqual({ ok: true, value: { mtime: 9, size: 4 } });
    expect(await save(there("theirs"))).toMatchObject({ ok: false, code: "changed" });
  });
  it("puts paths together inside the project and outside it", () => {
    expect([within("", "a"), within("src", "a"), within("D:/", "a"), within("/", "a")]).toEqual(["a", "src/a", "D:/a", "/a"]);
    expect([isWhole("D:/x"), isWhole("/x"), isWhole("src/x")]).toEqual([true, true, false]);
    expect(crumbs("/etc/hosts").map((c) => c.path)).toEqual(["/etc", "/etc/hosts"]);
    expect(crumbs("D:/w/a.ts").map((c) => c.path)).toEqual(["D:", "D:/w", "D:/w/a.ts"]);
    expect(fromHere(" .\\src\\a.ts ")).toBe("src/a.ts");
  });
});

describe("showing it", () => {
  it("knows a file by its name, and text by its bytes", () => {
    expect([kindOf("a/B.PDF"), kindOf("x.mp4"), kindOf("README.md"), kindOf("Makefile")]).toEqual(["pdf", "video", "markdown", "code"]);
    expect(decodeText(new Uint8Array([0x61, 0x0d, 0x0a, 0x62]))).toBe("a\nb");
    expect(decodeText(new Uint8Array([1, 0, 2]))).toBeNull();
    expect(decodeText(new Uint8Array([0xff, 0xfe, 0x61, 0]))).toBe("a");
  });
  it("numbers a difference's lines on both sides", () => {
    const d = parseDiff("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3,3 +3,3 @@ fn\n same\n-old\n+new\n\\ No newline at end of file\n");
    expect(d.map((l) => [l.kind, l.old, l.now])).toEqual([["hunk", undefined, undefined], ["same", 3, 3], ["del", 4, undefined], ["add", undefined, 4]]);
  });
  it("colours code without losing a character", () => {
    const code = "/* a\n b */ const x = 'it\\'s'; // end\nlet n = 0x1F + 2.5;\nfn f<'a>(s: &'a str) {}";
    for (const ext of ["ts", "rs", "py", "html", "txt", "lua", "css", "sql"]) {
      expect(highlight(code, ext).map((l) => l.map((t) => t[0]).join("")).join("\n"), ext).toBe(code);
    }
    const ts = highlight(code, "ts");
    expect(ts[1][0]).toEqual([" b */", "c"]);
    expect(ts[1].filter((t) => t[1] === "k").map((t) => t[0])).toEqual(["const"]);
    expect(ts[1].at(-1)).toEqual(["// end", "c"]);
    expect(highlight(code, "rs")[3].some((t) => t[1] === "s")).toBe(false);
  });
});

describe("words for the agent", () => {
  const note = { path: "a.ts", line: 3, code: "  let `x`", text: "why?\nreally" };
  it("comments name their place, and take one line where a line's end would send", () => {
    expect(notesText([note])).toBe("a.ts:3 `let 'x'`: why?\nreally\n");
    expect(notesText([note, { ...note, line: 4, gone: true }]).split("\n- ")).toHaveLength(2);
    expect(notesText([note, note], true)).not.toContain("\n");
  });
  it("reads the @name being typed, and quotes", () => {
    expect(atWord("look at @src/ma", 15)).toEqual({ from: 9, q: "src/ma" });
    expect(atWord("me@example.com", 14)).toBeNull();
    expect(atWord("@a", 2)).toBeNull();
    expect(quoted("a\n\nb ")).toBe("> a\n>\n> b\n\n");
  });
});

describe("the files a session named", () => {
  it("come last named first, each once, without folders and addresses", () => {
    const lines = ["Read src/a.ts and src/b.ts:12", "see https://example.com/x.html and src/lib/", "● Update(src\\a.ts)"];
    expect(namedFiles(lines)).toEqual([{ path: "src\\a.ts", line: undefined }, { path: "src/b.ts", line: 12 }]);
    expect(namedFiles(lines, 1)).toHaveLength(1);
  });
});
