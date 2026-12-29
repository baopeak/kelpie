// An agent's message on the phone: paragraphs, headings, tables, lists and fenced code, as plain text nodes. Used by the chat and by a terminal's older messages.
import { For } from "solid-js";
import { Dynamic } from "solid-js/web";
import { Linked } from "./linked";
import { inlineParts, proseBlocks } from "./prose";

/** Text with fenced code as code blocks; everything else as is, line breaks kept. Plain text nodes only: nothing is parsed into markup. */
function splitFences(text: string): { code: boolean; text: string }[] {
  const out: { code: boolean; text: string }[] = [];
  let code = false;
  let buf: string[] = [];
  const flush = () => {
    if (buf.length) out.push({ code, text: buf.join("\n") });
    buf = [];
  };
  for (const line of text.split("\n")) {
    if (/^\s*```/.test(line)) {
      flush();
      code = !code;
    } else buf.push(line);
  }
  flush();
  return out;
}

/** A line of prose with its **bold** and `code`, each piece a text node. */
function Inlines(props: { text: string }) {
  return <For each={inlineParts(props.text)}>{(p) => (p.kind === "bold" ? <strong><Linked text={p.text} /></strong> : p.kind === "code" ? <code><Linked text={p.text} /></code> : <Linked text={p.text} />)}</For>;
}

export function Rich(props: { text: string }) {
  return (
    <For each={splitFences(props.text)}>
      {(b) =>
        b.code ? (
          <pre class="code"><Linked text={b.text} /></pre>
        ) : (
          <For each={proseBlocks(b.text)}>
            {(p) =>
              p.kind === "para" ? (
                <p class="prose"><Inlines text={p.text} /></p>
              ) : p.kind === "head" ? (
                <p class="prose md-head" classList={{ top: p.level < 3 }} role="heading" aria-level={p.level}><Inlines text={p.text} /></p>
              ) : p.kind === "table" ? (
                <div class="md-table prose"><table><thead><tr><For each={p.head}>{(c) => <th><Inlines text={c} /></th>}</For></tr></thead><tbody><For each={p.rows}>{(r) => <tr><For each={r}>{(c) => <td><Inlines text={c} /></td>}</For></tr>}</For></tbody></table></div>
              ) : (
                <Dynamic component={p.ordered ? "ol" : "ul"} class="md-list" start={p.ordered && p.start !== 1 ? p.start : undefined}><For each={p.items}>{(item) => <li><Inlines text={item} /></li>}</For></Dynamic>
              )
            }
          </For>
        )
      }
    </For>
  );
}
