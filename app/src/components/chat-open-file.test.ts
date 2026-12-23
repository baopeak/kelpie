// What a click on something the agent named does: the path it reaches the viewer with, the toast
// when it does not, and that nothing is handed to the operating system to launch.
import { beforeEach, describe, expect, it, vi } from "vitest";

const { notify, openFile, readFile, quickOpen, pathResolve, openEntry, revealEntry, openUrl, openPath, revealItemInDir, ipcExtras } = vi.hoisted(() => ({
  notify: vi.fn(),
  openFile: vi.fn(),
  readFile: vi.fn(),
  quickOpen: vi.fn(),
  pathResolve: vi.fn(),
  openEntry: vi.fn(async () => {}),
  revealEntry: vi.fn(async () => {}),
  openUrl: vi.fn(async () => {}),
  openPath: vi.fn(),
  revealItemInDir: vi.fn(),
  ipcExtras: {} as { statLocal?: ReturnType<typeof vi.fn>; platformInfo?: ReturnType<typeof vi.fn> },
}));
vi.mock("../lib/store", () => ({ store: { notify, openFile, activeProject: () => project } }));
const { openContextMenu } = vi.hoisted(() => ({ openContextMenu: vi.fn() }));
const { revealInTree } = vi.hoisted(() => ({ revealInTree: vi.fn() }));
vi.mock("../lib/tree-reveal", () => ({ revealInTree }));
vi.mock("../lib/ipc", () => ({
  readFile,
  quickOpen,
  pathResolve,
  openEntry,
  revealEntry,
  get statLocal() {
    return ipcExtras.statLocal;
  },
  get platformInfo() {
    return ipcExtras.platformInfo;
  },
}));
vi.mock("./context-menu", () => ({ openContextMenu }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl, openPath, revealItemInDir }));
// The project is on a Windows drive: paths read as Windows reads them, whatever runs the tests.
vi.mock("../lib/platform", async (actual) => ({ ...(await actual<typeof import("../lib/platform")>()), isWindows: true }));

import { openChatFile, openChatLink, openStandaloneLocalFile, resolveChatFile } from "./chat-open-file";
import { setLocalHome } from "../lib/outside-file";

const project = { id: "p1", name: "proj", path: "D:\\proj", color: "#fff" } as any;
const hit = (path: string) => ({ path, score: 1, indices: [], is_dir: false });

/** Lets the promise chains started by a click finish. */
const settled = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
};

beforeEach(() => {
  vi.clearAllMocks();
  setLocalHome("");
  delete ipcExtras.statLocal;
  delete ipcExtras.platformInfo;
  readFile.mockResolvedValue({ size: 1 });
  quickOpen.mockResolvedValue([]);
  // Nothing exists unless a test says so: the fallback tests exercise the name search.
  pathResolve.mockResolvedValue([null]);
});
const resolved = (rel: string, isDir = false) => pathResolve.mockResolvedValue([{ rel, is_dir: isDir }]);

describe("openChatFile", () => {
  it("opens a file the resolver finds, at its line", async () => {
    resolved("src/a.ts");
    await openChatFile(project, { path: "src\\a.ts", line: 42 });
    expect(pathResolve).toHaveBeenCalledWith("D:\\proj", undefined, ["src\\a.ts"]);
    expect(openFile).toHaveBeenCalledWith("p1", "src/a.ts", { line: 42 });
    expect(notify).not.toHaveBeenCalled();
  });

  it("opens an absolute path inside the project as the resolver names it, also from Git Bash", async () => {
    pathResolve.mockImplementation(async (_r: string, _c: unknown, cs: string[]) =>
      cs.map((c: string) => {
        if (c.endsWith("a.ts")) return { rel: "src/a.ts", is_dir: false };
        if (c.endsWith("b.ts")) return { rel: "src/b.ts", is_dir: false };
        return null;
      }));
    await openChatFile(project, { path: "d:/PROJ/src/a.ts" });
    expect(openFile).toHaveBeenCalledWith("p1", "src/a.ts", { line: undefined });
    await openChatFile(project, { path: "/d/proj/src/b.ts" });
    expect(openFile).toHaveBeenLastCalledWith("p1", "src/b.ts", { line: undefined });
  });

  it("opens a local file outside the project by its absolute path, read by its folder and name", async () => {
    const cases = [
      ["C:\\Windows\\system32\\drivers\\etc\\hosts", "C:/Windows/system32/drivers/etc", "hosts", "C:/Windows/system32/drivers/etc/hosts"],
      ["D:\\other\\a.ts", "D:/other", "a.ts", "D:/other/a.ts"],
      ["../a.ts", "D:/", "a.ts", "D:/a.ts"],
      ["/d/other/notes.md", "D:/other", "notes.md", "D:/other/notes.md"],
    ];
    for (const [path, root, name, abs] of cases) {
      readFile.mockClear();
      openFile.mockClear();
      await openChatFile(project, { path, line: 7 });
      expect(readFile).toHaveBeenCalledWith(root, name, 1);
      expect(openFile).toHaveBeenCalledWith("p1", abs, { line: 7 });
    }
    expect(quickOpen).not.toHaveBeenCalled();
    expect(notify).not.toHaveBeenCalled();
  });

  it("never reads a network share or a drive-relative path, and says so", async () => {
    for (const path of ["\\\\host\\share\\a", "//host/share/a", "\\??\\UNC\\host\\share\\a.txt", "/??/UNC/host/share/a.txt", "D:a.ts", "/home/u/a.txt"]) {
      notify.mockClear();
      await openChatFile(project, { path });
      expect(notify).toHaveBeenCalledWith(`${path} is outside this project`);
    }
    expect(readFile).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
  });

  it("says a file outside the project is not found rather than opening an empty viewer", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    await openChatFile(project, { path: "D:\\other\\gone.ts" });
    expect(notify).toHaveBeenCalledWith("File not found: D:\\other\\gone.ts");
    expect(openFile).not.toHaveBeenCalled();
    expect(quickOpen).not.toHaveBeenCalled();
  });

  it("keeps a project on a host to its own files", async () => {
    await openChatFile({ ...project, path: "ssh://box/srv/proj", remote: { dest: "box", tmux: false } }, { path: "/etc/hosts" });
    expect(notify).toHaveBeenCalledWith("/etc/hosts is outside this project");
    expect(readFile).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
  });

  it("finds a file that moved by its name, when only one has that name", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    quickOpen.mockResolvedValue([hit("lib/a.ts.map"), hit("lib/a.ts")]);
    await openChatFile(project, { path: "src/a.ts", line: 3 });
    expect(quickOpen).toHaveBeenCalledWith("D:\\proj", "a.ts", 300, false, { withMeta: true });
    expect(openFile).toHaveBeenCalledWith("p1", "lib/a.ts", { line: 3 });
  });

  it("opens a bare name in the project folder even when others share its name", async () => {
    resolved("README.md");
    await openChatFile(project, { path: "README.md" });
    expect(openFile).toHaveBeenCalledWith("p1", "README.md", { line: undefined });
    expect(quickOpen).not.toHaveBeenCalled();
  });

  it("finds a bare name in a subfolder", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    quickOpen.mockResolvedValue([hit("src/foo.ts")]);
    await openChatFile(project, { path: "foo.ts" });
    expect(openFile).toHaveBeenCalledWith("p1", "src/foo.ts", { line: undefined });
  });

  it("narrows several of a name to the one whose path ends with what was named", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    quickOpen.mockResolvedValue([hit("content/items/261125-claude-ship/package/youtube-shorts.vi.md"), hit("content/items/261127-gpu-explainer/package/youtube-shorts.vi.md")]);
    // Both end with package/youtube-shorts.vi.md: the choice is the person's, listed at the click.
    const e = { preventDefault: () => {}, stopPropagation: () => {}, clientX: 10, clientY: 20 } as MouseEvent;
    await openChatFile(project, { path: "package\\youtube-shorts.vi.md" }, undefined, undefined, e);
    expect(openFile).not.toHaveBeenCalled();
    const items = openContextMenu.mock.calls[0]?.[1];
    expect(items?.map((i: { label: string }) => i.label)).toEqual([
      "content/items/261125-claude-ship/package/youtube-shorts.vi.md",
      "content/items/261127-gpu-explainer/package/youtube-shorts.vi.md",
    ]);
    // Picking one opens it in the viewer, at the line.
    openFile.mockClear();
    items[1].run();
    expect(openFile).toHaveBeenCalledWith("p1", "content/items/261127-gpu-explainer/package/youtube-shorts.vi.md", { line: undefined });
  });

  it("lists the newest of several files first, suffix matches still ahead of the rest", async () => {
    const mtimes: Record<string, number> = {
      "content/items/261125-local-ai-guide/package/youtube.vi.md": 100,
      "content/items/261204-jensen-huang-hearing/package/youtube.vi.md": 300,
      "content/items/261127-gpu-explainer/package/youtube.vi.md": 200,
      "content/old/youtube.vi.md": 900,
    };
    readFile.mockImplementation(async (_root: string, path: string) => {
      if (path in mtimes) return { size: 1, mtime: mtimes[path] };
      throw new Error("not found");
    });
    quickOpen.mockResolvedValue(Object.keys(mtimes).map((p) => hit(p)));
    const found = await resolveChatFile(project, { path: "package\\youtube.vi.md" });
    expect(found).toEqual({
      choices: [
        "content/items/261204-jensen-huang-hearing/package/youtube.vi.md",
        "content/items/261127-gpu-explainer/package/youtube.vi.md",
        "content/items/261125-local-ai-guide/package/youtube.vi.md",
        "content/old/youtube.vi.md",
      ],
    });
  });

  it("lists the newest file of a common name even when more than fifty shorter paths share it", async () => {
    const newest = "content/items/261223-if-backward-earth/package/thumb-1.png";
    const all = [...Array.from({ length: 56 }, (_, i) => ({ ...hit(`i${i}/thumb-1.png`), mtime: i + 1 })), { ...hit(newest), mtime: 1000 }];
    quickOpen.mockImplementation(async (_root: string, _name: string, limit: number) => all.slice(0, limit));
    const e = { preventDefault: () => {}, stopPropagation: () => {}, clientX: 1, clientY: 2 } as MouseEvent;
    await openChatFile(project, { path: "thumb-1.png" }, undefined, "D:\\proj", e);
    expect(openFile).not.toHaveBeenCalled();
    expect(openContextMenu.mock.calls[0][1][0].label).toBe(newest);
    expect(readFile).not.toHaveBeenCalled();
  });

  it("opens the one file whose path ends with the named suffix, no questions asked", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    quickOpen.mockResolvedValue([hit("deep/a/package/x.md"), hit("deep/b/x.md")]);
    await openChatFile(project, { path: "package\\x.md" });
    expect(openFile).toHaveBeenCalledWith("p1", "deep/a/package/x.md", { line: undefined });
    expect(openContextMenu).not.toHaveBeenCalled();
  });

  it("orders the choices suffix matches first, then shorter paths, and caps them at ten", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    const found = await resolveChatFile(project, { path: "x.ts" });
    expect(found).toEqual({ error: "File not found: x.ts" });
    quickOpen.mockResolvedValue([hit("zz/deep/x.ts"), hit("a/x.ts"), hit("m/notme/y.ts")]);
    const again = await resolveChatFile(project, { path: "x.ts" });
    expect(again).toEqual({ choices: ["a/x.ts", "zz/deep/x.ts"] });
    quickOpen.mockResolvedValue(Array.from({ length: 15 }, (_, i) => hit(`d${String(i).padStart(2, "0")}/x.ts`)));
    const many = await resolveChatFile(project, { path: "x.ts" });
    expect((again as { choices: string[] }).choices.length).toBe(2);
    expect((many as { choices: string[] }).choices).toHaveLength(10);
  });

  it("says a file was not found, also when the search fails", async () => {
    readFile.mockRejectedValue(new Error("not found"));
    await openChatFile(project, { path: "src/x.ts" });
    expect(notify).toHaveBeenLastCalledWith("File not found: src/x.ts");
    quickOpen.mockRejectedValue(new Error("no host"));
    await openChatFile(project, { path: "src/y.ts" });
    expect(notify).toHaveBeenLastCalledWith("File not found: src/y.ts");
    expect(openFile).not.toHaveBeenCalled();
  });

  it("does not take a folder for a file", async () => {
    readFile.mockRejectedValue(new Error("is a directory"));
    quickOpen.mockResolvedValue([{ ...hit("src/x.ts/"), is_dir: true }]);
    await openChatFile(project, { path: "x.ts" });
    expect(openFile).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledWith("File not found: x.ts");
  });

  it("reveals a folder in the tree instead of opening the viewer", async () => {
    resolved("content/items/261208-x/output/listen", true);
    await openChatFile(project, { path: "content/items/261208-x/output/listen/" });
    expect(revealInTree).toHaveBeenCalledWith("p1", "content/items/261208-x/output/listen");
    expect(openFile).not.toHaveBeenCalled();
  });

  it("opens a folder in the OS file manager when Shift is held, never for a remote project", async () => {
    resolved("output/build", true);
    const e = { shiftKey: true, clientX: 1, clientY: 2 } as MouseEvent;
    await openChatFile(project, { path: "output/build/" }, undefined, undefined, e);
    expect(openEntry).toHaveBeenCalledWith("D:\\proj", "output/build");
    expect(revealInTree).not.toHaveBeenCalled();
    openEntry.mockClear();
    await openChatFile({ ...project, path: "ssh://box/srv/p", remote: { dest: "box", tmux: false } }, { path: "output/build/" }, undefined, undefined, e);
    expect(openEntry).not.toHaveBeenCalled();
    expect(revealInTree).toHaveBeenCalled();
  });

  it("works on a remote project", async () => {
    resolved("src/a.ts");
    const remote = { ...project, path: "ssh://host/home/u/p" };
    await openChatFile(remote, { path: "/home/u/p/src/a.ts", line: 2 });
    expect(pathResolve).toHaveBeenCalledWith("ssh://host/home/u/p", undefined, ["/home/u/p/src/a.ts"]);
    expect(openFile).toHaveBeenCalledWith("p1", "src/a.ts", { line: 2 });
  });
});

describe("what shows a file opening", () => {
  it("is told just before the file opens, so that the file ends up with the keyboard", async () => {
    const order: string[] = [];
    resolved("src/a.ts");
    openFile.mockImplementationOnce(() => void order.push("open"));
    await openChatFile(project, { path: "src/a.ts" }, () => order.push("told"));
    expect(order).toEqual(["told", "open"]);
  });

  it("is told for a file found elsewhere under its name, and through a link", async () => {
    readFile.mockRejectedValue(new Error("missing"));
    quickOpen.mockResolvedValue([hit("D:\\proj\\src\\a.ts")]);
    const told = vi.fn();
    await openChatFile(project, { path: "a.ts" }, told);
    expect(told).toHaveBeenCalledTimes(1);
    resolved("src/a.ts");
    openChatLink("src/a.ts", project, told);
    await settled();
    expect(told).toHaveBeenCalledTimes(2);
  });

  it("is not told when nothing opened, nor for a web link", async () => {
    const told = vi.fn();
    await openChatFile(project, { path: "\\\\host\\share\\a.ts" }, told);
    readFile.mockRejectedValue(new Error("missing"));
    await openChatFile(project, { path: "gone.ts" }, told);
    openChatLink("https://x.y", project, told);
    await settled();
    expect(told).not.toHaveBeenCalled();
  });
});

describe("openChatLink", () => {
  it("sends only http(s) to the browser", async () => {
    openChatLink("HTTPS://x.y/z", project);
    expect(openUrl).toHaveBeenCalledWith("https://x.y/z");
    expect(openFile).not.toHaveBeenCalled();
  });

  it("hands the opener an encoded address, never one with quotes or spaces", () => {
    openChatLink('https://x.y/" -foo', project);
    expect(openUrl).toHaveBeenCalledWith("https://x.y/%22%20-foo");
  });

  it("does nothing with an address that does not parse", async () => {
    openChatLink("https://[bad", project);
    await settled();
    expect(openUrl).not.toHaveBeenCalled();
    expect(readFile).not.toHaveBeenCalled();
  });

  it("opens a file link in the viewer, at its line", async () => {
    resolved("src/a.ts");
    openChatLink("file:///D:/proj/src/a.ts#L42-L51", project);
    await settled();
    expect(openFile).toHaveBeenCalledWith("p1", "src/a.ts", { line: 42 });
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("shows a local file outside the project in the viewer and launches nothing", async () => {
    openChatLink("C:\\Windows\\system32\\calc.exe", project);
    await settled();
    expect(openFile).toHaveBeenCalledWith("p1", "C:/Windows/system32/calc.exe", { line: undefined });
    expect(openUrl).not.toHaveBeenCalled();
    expect(openPath).not.toHaveBeenCalled();
    expect(revealItemInDir).not.toHaveBeenCalled();
  });

  it.each(["\\\\host\\x", "//host/x", "file://host/x", "javascript:alert(1)", "data:text/html,x", "ms-settings:privacy", "#top", ""])("does nothing at all for %j", async (href) => {
    openChatLink(href, project);
    await settled();
    expect(readFile).not.toHaveBeenCalled();
    expect(quickOpen).not.toHaveBeenCalled();
    expect(openUrl).not.toHaveBeenCalled();
    expect(openPath).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
    expect(notify).not.toHaveBeenCalled();
  });

  it("leaves file links inert without a project, web links still work", async () => {
    openChatLink("src/a.ts");
    await settled();
    expect(readFile).not.toHaveBeenCalled();
    expect(notify).not.toHaveBeenCalled();
    openChatLink("https://x.y");
    expect(openUrl).toHaveBeenCalledWith("https://x.y/");
  });
});

describe("resolveChatFile from a terminal's folder", () => {
  it("hands the folder to the native resolver, which stats it before the project root", async () => {
    resolved("sub/a.ts");
    expect(await resolveChatFile(project, { path: "a.ts" }, "D:\\proj\\sub")).toEqual({ rel: "sub/a.ts", isDir: false });
    expect(pathResolve).toHaveBeenCalledWith("D:\\proj", "D:\\proj\\sub", ["a.ts"]);
  });

  it("still opens a file outside the project by its absolute path when the resolver refuses it", async () => {
    expect(await resolveChatFile(project, { path: "../../etc/passwd.txt" }, "D:\\proj\\sub")).toEqual({ abs: "D:/etc/passwd.txt" });
    expect(readFile).toHaveBeenLastCalledWith("D:/etc", "passwd.txt", 1);
    expect(await resolveChatFile(project, { path: "D:\\other\\x.py" }, "D:\\proj\\sub")).toEqual({ abs: "D:/other/x.py" });
  });

  it("uses the resolver's answer for an absolute path inside the project, whatever the folder", async () => {
    resolved("x.py");
    expect(await resolveChatFile(project, { path: "D:\\proj\\x.py" }, "D:\\proj\\sub")).toEqual({ rel: "x.py", isDir: false });
  });

  it("expands ~/Downloads and %USERPROFILE% paths outside the project for files and folders", async () => {
    setLocalHome("C:\\Users\\u");
    await openChatFile(project, { path: "~/Downloads/merged_6304206830640194151.mp4" }, undefined, "D:\\proj");
    expect(readFile).toHaveBeenCalledWith("C:/Users/u/Downloads", "merged_6304206830640194151.mp4", 1);
    expect(openFile).toHaveBeenCalledWith("p1", "C:/Users/u/Downloads/merged_6304206830640194151.mp4", { line: undefined });
    expect(quickOpen).not.toHaveBeenCalled();

    // Native statLocal also handles ~/ folders before localHome is cached, revealing them in Explorer rather than opening FileViewer.
    setLocalHome("");
    openFile.mockClear();
    ipcExtras.statLocal = vi.fn(async (p: string) =>
      p === "~/Downloads" ? { abs: "C:/Users/u/Downloads", is_dir: true } : null,
    );
    await openChatFile(project, { path: "~/Downloads" }, undefined, "D:\\proj");
    expect(revealEntry).toHaveBeenCalledWith("C:/Users/u", "Downloads");
    expect(openFile).not.toHaveBeenCalled();
  });

  it("opens ~/Downloads and cwd-relative paths from a standalone local terminal", async () => {
    setLocalHome("C:\\Users\\u");
    await openStandaloneLocalFile({ path: "~/Downloads/merged_6304206830640194151.mp4" });
    expect(openFile).toHaveBeenCalledWith("p1", "C:/Users/u/Downloads/merged_6304206830640194151.mp4", { line: undefined });

    openFile.mockClear();
    await openStandaloneLocalFile({ path: "Downloads/clip.mp4" }, undefined, { cwd: "C:\\Users\\u" });
    expect(openFile).toHaveBeenCalledWith("p1", "C:/Users/u/Downloads/clip.mp4", { line: undefined });
  });
});