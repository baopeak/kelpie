import { describe, expect, it, vi } from "vitest";

vi.mock("./ipc", () => ({ listDir: vi.fn(), readFile: vi.fn() }));
vi.mock("./store", () => ({ store: { state: { settings: { promptTemplates: [] } }, setSettings: vi.fn() } }));
vi.mock("./platform", () => ({ uid: () => "abc123" }));

const { extractPromptVariables, parsePromptMarkdown, renderPromptTemplate, BUILTIN_PROMPTS } = await import("./prompt-library");

describe("prompt-library", () => {
  it("extracts variables in order, deduplicates, and marks built-in workspace vars", () => {
    const vars = extractPromptVariables("Review {{file}} on {{branch}} focusing on {{focus:security}} and {{focus}} in {{project}}");
    expect(vars).toEqual([
      { name: "file", defaultValue: "", builtin: true },
      { name: "branch", defaultValue: "", builtin: true },
      { name: "focus", defaultValue: "security", builtin: false },
      { name: "project", defaultValue: "", builtin: true },
    ]);
  });

  it("renders user overrides, workspace context, defaults, and nested defaults cleanly", () => {
    const out = renderPromptTemplate(
      "Refactor {{target:{{file}}}} on {{branch}} for {{goal:clarity}} ({{custom}})",
      { goal: "performance" },
      { file: "src/app.ts", branch: "feat/x" },
    );
    expect(out).toBe("Refactor src/app.ts on feat/x for performance ({{custom}})");

    const explicit = renderPromptTemplate(
      "Refactor {{target:{{file}}}} on {{branch}}",
      { target: "src/custom.ts", branch: "main" },
      { file: "src/app.ts", branch: "feat/x" },
    );
    expect(explicit).toBe("Refactor src/custom.ts on main");
  });

  it("parses project markdown templates with YAML frontmatter", () => {
    const md = [
      "---",
      'title: "Release Checklist"',
      "description: Verify release readiness",
      "tags: [release, qa]",
      "agent: claude",
      "---",
      "",
      "Run checks for {{version}} on {{branch}}.",
    ].join("\n");
    const parsed = parsePromptMarkdown(md, ".kelpie/prompts/release-checklist.md");
    expect(parsed.id).toBe("project:.kelpie/prompts/release-checklist.md");
    expect(parsed.title).toBe("Release Checklist");
    expect(parsed.description).toBe("Verify release readiness");
    expect(parsed.tags).toEqual(["release", "qa"]);
    expect(parsed.agent).toBe("claude");
    expect(parsed.source).toBe("project");
    expect(parsed.body).toBe("Run checks for {{version}} on {{branch}}.");
  });

  it("falls back to filename when frontmatter is absent", () => {
    const parsed = parsePromptMarkdown("Inspect {{area}} carefully.", ".kelpie/prompts/quick_audit.md");
    expect(parsed.title).toBe("Quick Audit");
    expect(parsed.body).toBe("Inspect {{area}} carefully.");
  });

  it("ships non-empty built-in templates with unique ids", () => {
    const ids = new Set(BUILTIN_PROMPTS.map((p) => p.id));
    expect(ids.size).toBe(BUILTIN_PROMPTS.length);
    expect(BUILTIN_PROMPTS.length).toBeGreaterThanOrEqual(6);
  });
});
