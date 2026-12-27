// Text with what can be tapped in it: a path opens the file here (files-state.ts), a web address opens in the browser.
import { For, Show } from "solid-js";
import { segments } from "./files";
import { canOpenFiles } from "./files-state";

export function Linked(props: { text: string }) {
  const segs = () => segments(props.text, canOpenFiles());
  return (
    <Show when={segs()} fallback={props.text}>
      <For each={segs()!}>
        {(s) =>
          s.path ? <span class="path" role="link" data-path={s.path} data-line={s.line}>{s.text}</span>
          : s.url ? <a class="path" href={s.url} target="_blank" rel="noopener noreferrer">{s.text}</a>
          : s.local ? <span class="path" role="link" data-local={s.local}>{s.text}</span>
          : <>{s.text}</>
        }
      </For>
    </Show>
  );
}
