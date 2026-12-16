// Warp-style parameterized Prompt & Workflow Library: curated built-in workflows, user templates
// stored in settings, and repo-versioned `.kelpie/prompts/*.md` files with YAML frontmatter and
// `{{variable}}` / `{{variable:default}}` placeholders plus auto-resolved workspace context.
import { listDir, readFile } from "./ipc";
import { store } from "./store";
import { uid } from "./platform";
import type { PromptTemplate } from "./types";

export const WORKSPACE_VARS = new Set(["project", "branch", "cwd", "file"]);

export interface PromptVar {
  name: string;
  defaultValue: string;
  builtin: boolean;
}

export interface WorkspaceContext {
  project?: string;
  branch?: string;
  cwd?: string;
  file?: string;
}

export const BUILTIN_PROMPTS: PromptTemplate[] = [
  {
    id: "builtin:code-review",
    title: "Deep Code Review",
    description: "Audit current diff for bugs, race conditions, security flaws, and edge cases.",
    tags: ["review", "quality"],
    source: "builtin",
    body: [
      "Review @diff in {{project}} (branch `{{branch}}`) with a high engineering bar.",
      "Focus on {{focus:correctness, concurrency, security, and error handling}}.",
      "",
      "For each finding, include:",
      "- Exact `file:line` reference",
      "- Root cause & concrete failure scenario",
      "- Minimal fix recommendation",
    ].join("\n"),
  },
  {
    id: "builtin:tdd-bugfix",
    title: "TDD Bug Fix",
    description: "Reproduce a bug with a failing regression test first, prove the root cause, then fix.",
    tags: ["debug", "tdd"],
    source: "builtin",
    body: [
      "Fix the following bug in {{project}} using test-driven development:",
      "",
      "Symptom: {{symptom}}",
      "Expected behavior: {{expected}}",
      "",
      "1. Locate the root cause and cite exact files/lines.",
      "2. Add a failing regression test that reproduces the bug.",
      "3. Implement the minimal fix without weakening existing tests.",
      "4. Run the affected test suite and verify everything passes.",
    ].join("\n"),
  },
  {
    id: "builtin:arch-plan",
    title: "Architecture & Implementation Plan",
    description: "Design a deep, minimal plan before editing code.",
    tags: ["plan", "design"],
    source: "builtin",
    body: [
      "Design an implementation plan for: {{goal}}",
      "",
      "Constraints: {{constraints:follow existing repo patterns, keep diffs minimal, preserve backward compatibility}}.",
      "",
      "Before making edits, outline:",
      "1. Affected modules & data flow",
      "2. Edge cases & failure modes",
      "3. Verification & test strategy",
    ].join("\n"),
  },
  {
    id: "builtin:security-audit",
    title: "Security & Secrets Audit",
    description: "Inspect code for injection, path traversal, auth bypass, and credential leaks.",
    tags: ["security", "review"],
    source: "builtin",
    body: [
      "Run a focused security audit on {{scope:the current uncommitted changes (@diff)}} in {{project}}.",
      "",
      "Check specifically for:",
      "- Command/SQL/XSS injection and unsafe path joins",
      "- Broken access controls or privilege escalation",
      "- Leaked secrets, tokens, or PII in logs/errors/responses",
      "- Unbounded inputs or denial-of-service vectors",
      "",
      "Report findings ranked by severity with concrete patches.",
    ].join("\n"),
  },
  {
    id: "builtin:safe-refactor",
    title: "Safe Refactor",
    description: "Restructure a module cleanly while preserving all external contracts.",
    tags: ["refactor"],
    source: "builtin",
    body: [
      "Refactor {{target:{{file}}}} to improve {{goal:clarity, modularity, and testability}}.",
      "",
      "Rules:",
      "- Keep all external APIs and behavior identical.",
      "- Verify existing tests pass before and after.",
      "- Add tests for any uncovered invariants before moving code.",
    ].join("\n"),
  },
  {
    id: "builtin:regression-tests",
    title: "Write Regression Tests",
    description: "Generate focused behavior-level tests covering happy paths and edge cases.",
    tags: ["tests"],
    source: "builtin",
    body: [
      "Write thorough behavior-level tests for {{area:{{file}}}} in {{project}}.",
      "",
      "Cover:",
      "- Core contract and normal paths",
      "- Boundary conditions, empty/malformed inputs, and error recovery",
      "- Any regressions recently introduced on branch `{{branch}}`",
      "",
      "Run the test suite and report exact pass/fail results.",
    ].join("\n"),
  },
  {
    id: "builtin:pr-summary",
    title: "PR Summary & Test Plan",
    description: "Draft a crisp pull request title, summary, and verification checklist.",
    tags: ["git", "pr"],
    source: "builtin",
    body: [
      "Inspect the changes on branch `{{branch}}` against `{{base:main}}` in {{project}} and draft a PR description:",
      "- Conventional PR title",
      "- Concise summary of why & what changed (bullet points)",
      "- Risks / migration notes (if any)",
      "- Concrete verification & test plan",
    ].join("\n"),
  },
  {
    id: "builtin:trace-codepath",
    title: "Trace & Explain Codepath",
    description: "Map how a feature or request flows end-to-end across modules.",
    tags: ["explore"],
    source: "builtin",
    body: [
      "Trace `{{entry_point}}` end-to-end in {{project}}.",
      "",
      "Provide:",
      "- Step-by-step call flow with `file:line` links",
      "- State mutations and IPC / persistence boundaries",
      "- Key invariants and gotchas to watch when modifying it",
    ].join("\n"),
  },
];

const VAR_RE = /\{\{\s*([a-zA-Z_][a-zA-Z0-9_-]*)(?::([^{}]*))?\s*\}\}/g;

/** Extracts deduplicated `{{var}}` / `{{var:default}}` placeholders in order of first appearance. */
export function extractPromptVariables(body: string): PromptVar[] {
  const seen = new Map<string, PromptVar>();
  for (const m of body.matchAll(VAR_RE)) {
    const name = m[1];
    const defaultValue = (m[2] ?? "").trim();
    if (!seen.has(name)) {
      seen.set(name, { name, defaultValue, builtin: WORKSPACE_VARS.has(name) });
    } else if (defaultValue && !seen.get(name)!.defaultValue) {
      seen.get(name)!.defaultValue = defaultValue;
    }
  }
  return [...seen.values()];
}

/** Substitutes `{{var}}` / `{{var:default}}` using user values first, then workspace context,
 *  then the template default (leaving empty vars cleanly substituted). */
export function renderPromptTemplate(body: string, values: Record<string, string>, ctx: WorkspaceContext = {}): string {
  const builtins: Record<string, string> = {
    project: ctx.project ?? "",
    branch: ctx.branch ?? "",
    cwd: ctx.cwd ?? "",
    file: ctx.file ?? "",
  };
  // Two passes allow a default like `{{target:{{file}}}}` to resolve cleanly.
  const pass = (input: string) =>
    input.replace(VAR_RE, (_full, name: string, fallback?: string) => {
      const explicit = values[name];
      if (explicit !== undefined && explicit.trim() !== "") return explicit;
      if (WORKSPACE_VARS.has(name) && builtins[name]) return builtins[name];
      const def = (fallback ?? "").trim();
      if (def) return def;
      return `{{${name}}}`;
    });
  return pass(pass(body));
}

/** Parses a project `.kelpie/prompts/<name>.md` file with optional YAML frontmatter. */
export function parsePromptMarkdown(raw: string, relativePath: string): PromptTemplate {
  const text = raw.replace(/\r\n/g, "\n");
  const fallbackTitle =
    relativePath
      .replace(/\\/g, "/")
      .split("/")
      .pop()
      ?.replace(/\.md$/i, "")
      .replace(/[-_]+/g, " ")
      .replace(/\b\w/g, (c) => c.toUpperCase()) || "Prompt";

  let title = fallbackTitle;
  let description: string | undefined;
  let tags: string[] | undefined;
  let agent: string | undefined;
  let body = text.trim();

  if (text.startsWith("---\n")) {
    const end = text.indexOf("\n---", 4);
    if (end !== -1) {
      const fm = text.slice(4, end);
      body = text.slice(end + 4).replace(/^\s*\n/, "").trim();
      for (const line of fm.split("\n")) {
        const idx = line.indexOf(":");
        if (idx === -1) continue;
        const key = line.slice(0, idx).trim().toLowerCase();
        const val = line.slice(idx + 1).trim().replace(/^["']|["']$/g, "");
        if (!val) continue;
        if (key === "title" || key === "name") title = val;
        else if (key === "description") description = val;
        else if (key === "agent") agent = val;
        else if (key === "tags") {
          tags = val
            .replace(/^\[|\]$/g, "")
            .split(",")
            .map((t) => t.trim().replace(/^["']|["']$/g, ""))
            .filter(Boolean);
        }
      }
    }
  }
  return {
    id: `project:${relativePath.replace(/\\/g, "/")}`,
    title,
    description,
    body,
    tags,
    agent,
    source: "project",
    path: relativePath.replace(/\\/g, "/"),
  };
}

/** Loads repo-versioned prompt templates from `<projectRoot>/.kelpie/prompts/*.md`. */
export async function loadProjectPromptTemplates(projectRoot: string): Promise<PromptTemplate[]> {
  try {
    const entries = await listDir(projectRoot, ".kelpie/prompts");
    const mdFiles = entries.filter((e) => !e.is_dir && /\.md$/i.test(e.name)).slice(0, 64);
    const out: PromptTemplate[] = [];
    for (const f of mdFiles) {
      const rel = `.kelpie/prompts/${f.name}`;
      const content = await readFile(projectRoot, rel, 64 * 1024).catch(() => null);
      if (content && !content.binary && content.text?.trim()) {
        out.push(parsePromptMarkdown(content.text, rel));
      }
    }
    return out;
  } catch {
    return [];
  }
}

export function userPromptTemplates(): PromptTemplate[] {
  return (store.state.settings.promptTemplates ?? []).map((t) => ({ ...t, source: "user" as const }));
}

export function saveUserPromptTemplate(tpl: Omit<PromptTemplate, "id" | "source"> & { id?: string }): PromptTemplate {
  const existing = store.state.settings.promptTemplates ?? [];
  const id = tpl.id && !tpl.id.startsWith("builtin:") && !tpl.id.startsWith("project:") ? tpl.id : `user:${uid()}`;
  const clean: PromptTemplate = {
    id,
    title: tpl.title.trim() || "Untitled Prompt",
    description: tpl.description?.trim() || undefined,
    body: tpl.body.trim(),
    tags: tpl.tags?.map((x) => x.trim()).filter(Boolean),
    agent: tpl.agent?.trim() || undefined,
    source: "user",
  };
  const idx = existing.findIndex((p) => p.id === id);
  const next = idx >= 0 ? existing.map((p, i) => (i === idx ? clean : p)) : [clean, ...existing];
  store.setSettings({ promptTemplates: next });
  return clean;
}

export function deleteUserPromptTemplate(id: string) {
  const next = (store.state.settings.promptTemplates ?? []).filter((p) => p.id !== id);
  store.setSettings({ promptTemplates: next });
}
