// What the transcript's links and inline code point at. All of it is agent output, so untrusted:
// these functions only read text, and only `web` and project-relative paths lead anywhere.
import { Marked } from "marked";
import type { Project } from "../lib/types";

export * from "./file-refs";

/** `path` relative to the project folder, or null when it lies outside. A remote project's root
 *  is `ssh://host/abs`, its paths plain `/abs/…`. What comes back is never rooted: `D:foo` and
 *  `D:/proj//etc/x` would otherwise leave the project as soon as they are joined to its folder. */
export function projectRelative(project: Pick<Project, "path">, path: string): string | null {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const root = norm(project.path.replace(/^ssh:\/\/[^/]+/, ""));
  const p = norm(path).replace(/^\.\//, "");
  // Stricter than the file system: a name of dots and spaces is no real file, and reads like `..`.
  if (p.split("/").some((part) => /^\.\.[. ]*$/.test(part))) return null;
  const win = /^[a-zA-Z]:/.test(root);
  const same = (a: string, b: string) => (win ? a.toLowerCase() === b.toLowerCase() : a === b);
  const inside = same(p.slice(0, root.length), root) && p[root.length] === "/";
  const rel = !/^([a-zA-Z]:)?\//.test(p) ? p : inside ? p.slice(root.length + 1) : null;
  // On POSIX `a:b.txt` is an ordinary name.
  return rel && !(win ? /^([a-zA-Z]:|\/)/ : /^\//).test(rel) ? rel : null;
}

const escapeAttr = (s: string) => s.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

// DOMPurify's URI filter empties `file:///…`, `D:/x` and `a.ts:42` hrefs, and the app's other
// markdown must keep its normal links. So a chat link's target is data, read by `parseChatLink`
// alone on click, and its `href` is only there to make it a focusable link. A task list's state is
// text: chat refuses form controls.
const chatMarked = new Marked({
  gfm: true,
  renderer: {
    link({ href, title, tokens }) {
      const label = this.parser.parseInline(tokens);
      return `<a href="#" data-href="${escapeAttr(href)}" title="${escapeAttr(title || href)}">${label}</a>`;
    },
    checkbox({ checked }) {
      return checked ? "☑ " : "☐ ";
    },
  },
});

/** A reply as HTML, not yet sanitized. */
export const chatMarkdownHtml = (text: string) => chatMarked.parse(text, { async: false }) as string;

/** DOMPurify's settings for a reply. A form or an image map navigates the window on click, and
 *  `style`, `class` (any of the app's own, like the fixed `.toast`) or an open `<dialog>` could lay a reply
 *  over the approval buttons. Table cells keep their alignment: marked writes it as `align=`. */
export const CHAT_SANITIZE = {
  FORBID_TAGS: ["style", "form", "input", "button", "textarea", "select", "map", "area", "dialog"],
  FORBID_ATTR: ["style", "class"],
};
