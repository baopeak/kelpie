import { describe, expect, it } from "vitest";
import {
  buildTerminalDiagnosticPrompt,
  estimatePromptTokens,
  formatRecentCommits,
  formatSpecsSummary,
  formatTokenEstimate,
  trimDiagnosticOutput,
} from "./terminal-diagnostics";
import { parseSpec } from "./spec-index";

describe("terminal-diagnostics", () => {
  it("trims blank edges and caps long terminal output to trailing lines", () => {
    const raw = "\n\nline1\nline2\nline3\nline4\n\n";
    expect(trimDiagnosticOutput(raw, 2)).toBe("line3\nline4");
  });

  it("builds fix and explain prompts with safe backtick fencing", () => {
    expect(buildTerminalDiagnosticPrompt("   \n", "fix")).toBe("");
    const fix = buildTerminalDiagnosticPrompt("error[E0382]: borrow ```code```", "fix", "cargo");
    expect(fix).toContain('investigate the following terminal output from terminal "cargo"');
    expect(fix).toContain("````text\nerror[E0382]: borrow ```code```\n````");

    const explain = buildTerminalDiagnosticPrompt("warning: unused var", "explain");
    expect(explain).toContain("explain what happened");
  });

  it("estimates UTF-8 tokens and formats compact labels", () => {
    expect(estimatePromptTokens("   ")).toBe(0);
    expect(estimatePromptTokens("abcd")).toBe(1);
    expect(estimatePromptTokens("xin chào")).toBeGreaterThan(2);
    expect(formatTokenEstimate(420)).toBe("~420 tok");
    expect(formatTokenEstimate(2450)).toBe("~2.5k tok");
  });

  it("formats recent commits and active specs cleanly", () => {
    expect(formatRecentCommits([])).toBe("");
    expect(
      formatRecentCommits([
        { hash: "abcdef123", short: "abcdef1", author: "Alice", time: 1, subject: "feat: add broadcast" },
      ]),
    ).toBe("abcdef1 feat: add broadcast (Alice)");

    const doc = parseSpec("specs/auth/tasks.md", "# Auth\n- [x] Setup\n- [ ] Add OAuth\n", 1);
    const summary = formatSpecsSummary([doc]);
    expect(summary).toContain("## auth (1/2 done)");
    expect(summary).toContain("- [x] Setup");
    expect(summary).toContain("- [ ] Add OAuth");
  });
});
