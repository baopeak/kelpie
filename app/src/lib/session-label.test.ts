import { describe, expect, it } from "vitest";
import { sessionLabel, sessionTopic } from "./store";
import type { SessionInfo } from "./types";

const s = (over: Partial<SessionInfo>) => ({ name: null, title: null, kind: "claude", ...over }) as SessionInfo;

describe("what a session is called", () => {
  it("uses the person's name, then the agent's title, then what it was asked to do", () => {
    expect(sessionTopic(s({ name: "Mine", title: "✳ Fix it", task: "red-ring" }))).toBe("Mine");
    expect(sessionTopic(s({ title: "◐ Fix it", task: "red-ring" }))).toBe("Fix it");
    expect(sessionTopic(s({ title: "◐ Claude Code", task: "red-ring" }))).toBe("red-ring");
    expect(sessionTopic(s({ title: "C:\\bin\\agy.exe", kind: "agy" }))).toBeNull();
  });

  it("names the agent where no icon does", () => {
    expect(sessionLabel(s({ title: "◐ Claude Code", task: "red-ring" }))).toBe("Claude · red-ring");
    expect(sessionLabel(s({ name: "Mine" }))).toBe("Mine");
    expect(sessionLabel(s({ title: "◐ Claude Code" }))).toBe("Claude");
    expect(sessionLabel(s({ title: "~/proj", kind: "shell" }))).toBe("~/proj");
  });
});
