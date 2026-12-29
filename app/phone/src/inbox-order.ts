// The inbox: sessions across projects, grouped by what they ask of the person, or by the workspace they run in.
import type { SessionRow } from "./link";

export type GroupKey = "needs" | "working" | "done" | "idle" | "stopped";

/** Which group a session belongs to. A session that finished and was not looked at yet is "done". */
export function groupOf(s: SessionRow): GroupKey {
  if (!s.alive) return "stopped";
  if (s.status === "waiting") return "needs";
  if (s.status === "working") return "working";
  // A quiet sub-session that said it needs the person, or is blocked: the desktop shows it so too (`stateWithReport`).
  if (s.reported === "needs_user" || s.reported === "blocked") return "needs";
  return s.unread ? "done" : "idle";
}

const GROUP_ORDER: GroupKey[] = ["needs", "working", "done", "idle", "stopped"];

/** How sessions are ordered: by name A–Z, where a session keeps its place whatever it does, or by what happened last. */
export type InboxOrder = "recent" | "name";

/** The name each session is placed by. An agent retitles its session as it works, which would move it in an A–Z list: a session is placed by what
 *  it was called when this page first saw it, until the person names it. */
const placedBy = new Map<string, string>();
function placeName(s: SessionRow): string {
  if (s.name) {
    placedBy.set(s.id, s.name);
    return s.name;
  }
  let name = placedBy.get(s.id);
  if (name === undefined) placedBy.set(s.id, (name = labelOf(s)));
  return name;
}

/** By name in the alphabetical order of `locale` (the phone's language); equal names by id, so that nothing a session does moves it. */
function byName(locale?: string): (a: SessionRow, b: SessionRow) => number {
  const collator = new Intl.Collator(locale, { numeric: true });
  return (a, b) => collator.compare(placeName(a), placeName(b)) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
}

/** By name, or the most recent activity first with the longest wait first among those that need the person (unknown start last). */
function compare(group: GroupKey, order: InboxOrder = "recent", locale?: string): (a: SessionRow, b: SessionRow) => number {
  if (order === "name") return byName(locale);
  const recent = (a: SessionRow, b: SessionRow) => b.last_activity - a.last_activity;
  if (group === "needs") {
    return (a, b) => (a.waiting_since ?? Number.MAX_SAFE_INTEGER) - (b.waiting_since ?? Number.MAX_SAFE_INTEGER) || recent(a, b);
  }
  return recent;
}

export function groupSessions(rows: readonly SessionRow[], order: InboxOrder = "recent", locale?: string): { key: GroupKey; rows: SessionRow[] }[] {
  return GROUP_ORDER.map((key) => ({ key, rows: rows.filter((s) => groupOf(s) === key).sort(compare(key, order, locale)) })).filter((g) => g.rows.length);
}

/** The rows the inbox lists, and how many stopped ones it leaves out when stopped sessions are hidden. */
export function shownRows(rows: readonly SessionRow[], showStopped: boolean): { rows: SessionRow[]; hidden: number } {
  const shown = showStopped ? [...rows] : rows.filter((s) => s.alive);
  return { rows: shown, hidden: rows.length - shown.length };
}

/** The sessions that need the person now, the longest wait first. */
export const needsSessions = (rows: readonly SessionRow[]): SessionRow[] => rows.filter((s) => groupOf(s) === "needs").sort(compare("needs"));

/** What the list can be narrowed to: the sessions with news of one kind. */
export type News = "needs" | "done";
export const newsRows = (rows: readonly SessionRow[], news: News | null): SessionRow[] => (news ? rows.filter((s) => groupOf(s) === news) : [...rows]);

/** How many sessions need the person now (the badge). */
export const needsCount = (rows: readonly SessionRow[]) => rows.filter((s) => groupOf(s) === "needs").length;

/** What a session is called: its name, else a short title, else what it was asked to do, else its kind. A title that is only the
 *  agent's name or its program's path tells nothing. */
export function labelOf(s: SessionRow): string {
  if (s.name) return s.name;
  const title = s.title && s.title.length < 48 ? s.title.replace(/^[^\p{L}\p{N}(]+\s*/u, "") : "";
  const tells = title && !/^(claude( code)?|codex)$/i.test(title) && !/^[a-z]:\\|\.exe$/i.test(title);
  return (tells ? title : s.task) || title || s.kind;
}

/** Where a session runs, for the inbox's sections: its project when the computer named it, else the last folder of its working
 *  directory, else nothing (the inbox says "Other folders"). `key` tells the sections apart. */
export function workspaceOf(s: SessionRow, projects: Record<string, string>): { key: string; name: string | null } {
  if (s.project_id && projects[s.project_id]) return { key: s.project_id, name: projects[s.project_id] };
  const folder = (s.cwd || "").split(/[\\/]/).filter(Boolean).pop();
  // Folder names compare without case: Windows writes the same folder either way.
  return folder ? { key: `folder:${folder.toLowerCase()}`, name: folder } : { key: "other", name: null };
}

export const whereOf = (s: SessionRow, projects: Record<string, string>): string => workspaceOf(s, projects).name ?? "";

export interface Workspace {
  key: string;
  name: string | null;
  rows: SessionRow[];
}

/** One section per workspace. By name: sections and their sessions A–Z ("Other folders" last), whatever the sessions do. By activity: those with a
 *  session that needs the person first, then the most recently active; inside one, needs you, working, done, idle, stopped. */
export function groupByWorkspace(rows: readonly SessionRow[], projects: Record<string, string>, order: InboxOrder = "recent", locale?: string): Workspace[] {
  const byKey = new Map<string, Workspace>();
  for (const s of rows) {
    const w = workspaceOf(s, projects);
    const section: Workspace = byKey.get(w.key) ?? { ...w, rows: [] };
    section.rows.push(s);
    byKey.set(w.key, section);
  }
  if (order === "name") {
    const collator = new Intl.Collator(locale, { numeric: true });
    return [...byKey.values()]
      .map((w) => ({ ...w, rows: [...w.rows].sort(byName(locale)) }))
      .sort((a, b) => (a.name === null ? 1 : 0) - (b.name === null ? 1 : 0) || collator.compare(a.name ?? "", b.name ?? "") || (a.key < b.key ? -1 : 1));
  }
  const sections = [...byKey.values()].map((w) => ({ ...w, rows: groupSessions(w.rows, order, locale).flatMap((g) => g.rows) }));
  const needs = (w: Workspace) => (w.rows.some((s) => groupOf(s) === "needs") ? 1 : 0);
  const latest = (w: Workspace) => Math.max(...w.rows.map((s) => s.last_activity));
  return sections.sort((a, b) => needs(b) - needs(a) || latest(b) - latest(a));
}
