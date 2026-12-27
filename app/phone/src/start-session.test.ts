import { describe, expect, it, vi } from "vitest";
import type { Outcome } from "./link";
import { newSessionRequest, notReadyText, optionsOutcome, projectChoices, refusedText, sendStart, startOutcome, STILL_STARTING_MS, STILL_STARTING_TRIES } from "./start-session";

vi.mock("./i18n", () => ({ t: (s: string) => s }));

describe("starting a session from the phone", () => {
  it("asks for the project, the agent and a trimmed first prompt, leaving a blank one out, under one cid", () => {
    expect(newSessionRequest("p1", "claude", "  fix the build \n", "c1")).toEqual({ project_id: "p1", kind: "claude", prompt: "fix the build", cid: "c1" });
    expect(newSessionRequest("p1", "codex", "   ", "c2")).toEqual({ project_id: "p1", kind: "codex", cid: "c2" });
    expect(newSessionRequest("p1", "codex", "", "c3", true)).toEqual({ project_id: "p1", kind: "codex", worktree: true, cid: "c3" });
  });

  it("opens the session the computer started, also when the start was asked for before", () => {
    expect(startOutcome({ t: "ack", result: "ok", id: "s1" })).toEqual({ ok: true, id: "s1" });
    expect(startOutcome({ t: "ack", result: "ok", id: "s1", dup: true })).toEqual({ ok: true, id: "s1" });
  });

  it("says each refusal plainly, and the computer's own words for one it does not know", () => {
    const refused = (code: string, message = "English from the computer") => startOutcome({ t: "error", code, message } as Outcome);
    const said = (code: string) => (refused(code) as { message: string }).message;
    expect(said("busy")).toBe("Your computer is too busy to start a session now. Try again in a minute.");
    expect(said("not_installed")).toBe("That agent is not installed on your computer.");
    expect(said("not_ready")).toBe("Open an up-to-date Kelpie on your computer so this phone can start sessions.");
    expect(said("launch_refused")).toBe(refusedText());
    expect(said("in_progress")).toContain("still starting it");
    expect(said("rate_limited")).toBe("Starting sessions too fast: wait a few seconds and try again.");
    expect(said("no_project")).toContain("runs over SSH");
    expect(said("no_agent")).toContain("chat-only");
    expect(said("no_folder")).toBe("That project's folder is not on your computer any more.");
    expect(said("read_only")).toContain("cannot start sessions");
    expect(said("not_started"), "in the phone's words, never anything of the computer's").toBe("The session could not be started on your computer. Look there to see why.");
    expect(said("launch_changed")).toBe("Your computer's settings changed; try again.");
    expect(said("mobile_off")).toBe("Phone access was turned off on your computer.");
    expect(said("some_new_code")).toBe("English from the computer");
    for (const code of ["busy", "not_installed", "not_ready", "rate_limited", "no_project"]) expect(refused(code).ok).toBe(false);
  });

  it("asks again with the same request while the computer is still carrying out that very start, and stops at its answer", async () => {
    const sent: number[] = [];
    const waits: number[] = [];
    const answers: Outcome[] = [{ t: "error", code: "in_progress", message: "x" } as Outcome, { t: "error", code: "in_progress", message: "x" } as Outcome, { t: "ack", result: "ok", id: "s1", dup: true }];
    const o = await sendStart(async () => answers[sent.push(1) - 1], async (ms) => void waits.push(ms));
    expect(o).toEqual({ t: "ack", result: "ok", id: "s1", dup: true });
    expect(sent.length).toBe(3);
    expect(waits).toEqual([STILL_STARTING_MS, STILL_STARTING_MS]);
    // Any other answer is the answer at once; one that stays "still under way" is given up on.
    let n = 0;
    expect(await sendStart(async () => (n++, { t: "error", code: "busy", message: "x" } as Outcome), async () => {})).toMatchObject({ code: "busy" });
    expect(n).toBe(1);
    n = 0;
    expect(startOutcome(await sendStart(async () => (n++, { t: "error", code: "in_progress", message: "x" } as Outcome), async () => {})).ok).toBe(false);
    expect(n).toBe(STILL_STARTING_TRIES + 1);
  });

  it("says the computer is still starting it, never to start it later, when the link drops after the computer said it was under way", async () => {
    const inProgress = { t: "error", code: "in_progress", message: "x" } as Outcome;
    for (const after of [{ t: "offline" }, { t: "unknown" }] as Outcome[]) {
      const answers = [inProgress, after];
      let n = 0;
      const o = startOutcome(await sendStart(async () => answers[n++], async () => {}));
      expect(o.ok, after.t).toBe(false);
      expect((o as { message: string }).message, after.t).toBe("Your computer is still starting it. Look in the list in a moment.");
    }
    // Before the computer said anything of it, offline is offline: nothing was started.
    expect(startOutcome(await sendStart(async () => ({ t: "offline" }), async () => {}))).toEqual({ ok: false, message: "You are offline. Start it when the connection is back." });
  });

  it("says nothing started when it cannot know, and never keeps a start to send later", () => {
    expect(startOutcome({ t: "offline" })).toEqual({ ok: false, message: "You are offline. Start it when the connection is back." });
    expect((startOutcome({ t: "unknown" }) as { message: string }).message).toContain("it may have started");
    expect((startOutcome({ t: "ack" }) as { ok: boolean }).ok, "an answer without a session").toBe(false);
  });
});

describe("what the phone may start", () => {
  it("reads the projects and agents, or says to open Kelpie on the computer while it has none", () => {
    const projects = [{ id: "p1", name: "Shop" }];
    const agents = [{ kind: "claude", label: "Claude Code", skips: true }];
    expect(optionsOutcome({ t: "ack", ready: true, projects, agents })).toEqual({ ok: true, options: { ready: true, projects, agents } });
    expect(optionsOutcome({ t: "ack", ready: false, projects: [], agents: [], why: "Open an up-to-date Kelpie on your computer so this phone can start sessions." })).toEqual({ ok: false, message: notReadyText() });
    expect(optionsOutcome({ t: "error", code: "launch_refused", message: "x" } as Outcome)).toEqual({ ok: false, message: refusedText() });
    expect(optionsOutcome({ t: "error", code: "read_only", message: "x" } as Outcome).ok).toBe(false);
    expect(optionsOutcome({ t: "offline" }).ok).toBe(false);
  });

  it("offers the projects with sessions first, the most recently active first, then the rest in the computer's order", () => {
    const projects = [{ id: "a", name: "A" }, { id: "b", name: "B" }, { id: "c", name: "C" }, { id: "d", name: "D" }];
    const sessions = [{ project_id: "c", last_activity: 100 }, { project_id: "b", last_activity: 300 }, { project_id: "c", last_activity: 50 }, { project_id: null, last_activity: 900 }, { project_id: "gone", last_activity: 999 }];
    expect(projectChoices(projects, sessions).map((p) => p.id)).toEqual(["b", "c", "a", "d"]);
    expect(projectChoices(projects, []).map((p) => p.id)).toEqual(["a", "b", "c", "d"]);
  });
});
