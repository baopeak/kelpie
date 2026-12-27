// Colours for code on the phone: comments, strings, numbers and keywords, told apart by a small reader that knows families of languages, not
// languages. The desktop's editor brings a parser for each; that is far more than a phone should load to read a file.

export type Tok = [text: string, kind: "" | "c" | "s" | "n" | "k"];

const KEYWORDS = new Set(
  ("abstract as async await base bool boolean break byte case catch chan char class const constexpr continue crate debugger def default defer del delete do double dyn elif else " +
    "elseif end enum except export extends extern false False final finally float fn for foreach from func function global go goto if impl implements import in include inline " +
    "instanceof int interface internal is lambda let local long loop match mod module mut namespace new nil None not null nullptr of operator or and override package pass " +
    "private protected pub public raise readonly ref register return self Self sealed short signed static string struct super switch template then this throw throws trait " +
    "true True try type typedef typeof union undefined unless unsafe unsigned until use using val var virtual void volatile when where while with yield " +
    "select insert update delete create table alter drop join left right inner outer on group by order having limit values into set " +
    "echo fi done esac export").split(" "),
);

type Family = "c" | "hash" | "sql" | "lua" | "markup" | "css" | "plain";
const FAMILY: Record<string, Family> = {};
const family = (f: Family, exts: string) => exts.split(" ").forEach((e) => (FAMILY[e] = f));
family("c", "ts tsx mts cts js jsx mjs cjs rs go java kt kts swift c h cc cpp cxx hpp hh cs php dart scala json jsonc json5 zig proto gradle glsl sol");
family("hash", "py pyi rb pl r jl ex exs sh bash zsh fish ps1 psm1 toml yaml yml ini cfg conf env nix tf hcl graphql gql dockerfile makefile cmake");
family("sql", "sql hs elm");
family("lua", "lua");
family("css", "css scss sass less");
family("markup", "html htm xml svg vue svelte astro");
family("plain", "txt log csv tsv md mdx markdown lock out srt vtt ass diff patch");

const NUMBER = String.raw`\b(?:0[xXbBoO][\da-fA-F_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)\w*\b`;
const STRING = String.raw`"(?:[^"\\\n]|\\.)*"?|'(?:[^'\\\n]|\\.)*'?`;
const WORD = String.raw`[A-Za-z_$][\w$]*`;
const RULES: Record<Exclude<Family, "plain">, { open?: [string, string]; line: string; string: string }> = {
  c: { open: ["/*", "*/"], line: String.raw`\/\/.*`, string: `${STRING}|\`(?:[^\`\\\\]|\\\\.)*\`?` },
  css: { open: ["/*", "*/"], line: String.raw`(?!)`, string: STRING },
  hash: { line: String.raw`(?<![\w$&"'])#.*`, string: STRING },
  sql: { open: ["/*", "*/"], line: "--.*", string: STRING },
  lua: { open: ["--[[", "]]"], line: "--.*", string: STRING },
  markup: { open: ["<!--", "-->"], line: String.raw`(?!)`, string: String.raw`"[^"\n]*"` },
};
/** `'a` in Rust is a lifetime, not the start of a string. */
const RUST_STRING = String.raw`"(?:[^"\\\n]|\\.)*"?|'(?:[^'\\\n]|\\.[^']*)'`;

/** The lines of `text` in coloured pieces. */
export function highlight(text: string, ext: string): Tok[][] {
  const kind = FAMILY[ext] ?? "plain";
  const lines = text.split("\n");
  if (kind === "plain") return lines.map((l) => (l ? [[l, ""] as Tok] : []));
  const rule = RULES[kind];
  const esc = (s: string) => s.replace(/[[\]/*!<>-]/g, "\\$&");
  const re = new RegExp(`(?<o>${rule.open ? esc(rule.open[0]) : "(?!)"})|(?<c>${rule.line})|(?<s>${ext === "rs" ? RUST_STRING : rule.string})|(?<n>${NUMBER})|(?<k>${WORD})`, "g");
  let inside = false;
  return lines.map((line) => {
    // A minified line is no reading matter, and slow to read.
    if (line.length > 5000) return [[line, ""]];
    const out: Tok[] = [];
    const push = (t: string, k: Tok[1]) => {
      if (!t) return;
      const last = out[out.length - 1];
      if (last?.[1] === k) last[0] += t;
      else out.push([t, k]);
    };
    let at = 0;
    while (at < line.length) {
      if (inside) {
        const end = line.indexOf(rule.open![1], at);
        const to = end < 0 ? line.length : end + rule.open![1].length;
        push(line.slice(at, to), "c");
        inside = end < 0;
        at = to;
        continue;
      }
      re.lastIndex = at;
      const m = re.exec(line);
      if (!m) {
        push(line.slice(at), "");
        break;
      }
      push(line.slice(at, m.index), "");
      const g = m.groups!;
      if (g.o !== undefined) {
        inside = true;
        push(g.o, "c");
      } else push(m[0], g.c !== undefined ? "c" : g.s !== undefined ? "s" : g.n !== undefined ? "n" : KEYWORDS.has(m[0]) ? "k" : "");
      at = m.index + m[0].length;
    }
    return out;
  });
}
