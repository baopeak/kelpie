// A PDF's pages, drawn here by pdf.js (iPhones show only a PDF's first page inside a page). Loaded with the first PDF that is opened; the
// worker is a file of this app's own, as its content policy wants.
import * as pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import worker from "pdfjs-dist/legacy/build/pdf.worker.min.mjs?url";
import { createEffect, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { t } from "./i18n";
import { Zoomable } from "./zoomable";

pdfjs.GlobalWorkerOptions.workerSrc = worker;

/** An iPhone gives a canvas no more than this many pixels. */
const MAX_PIXELS = 12_000_000;

function Page(props: { doc: pdfjs.PDFDocumentProxy; n: number; scale: number; shape: number }) {
  let host!: HTMLDivElement;
  let drawn = 0;
  let job: { cancel(): void } | null = null;
  const [shape, setShape] = createSignal(props.shape);
  let near = false;
  const draw = async () => {
    const wide = host.clientWidth;
    if (!near || wide <= drawn) return;
    drawn = wide;
    job?.cancel();
    try {
      const page = await props.doc.getPage(props.n);
      const one = page.getViewport({ scale: 1 });
      setShape(one.height / one.width);
      const fit = Math.min((wide * (devicePixelRatio || 1)) / one.width, Math.sqrt(MAX_PIXELS / (one.width * one.height)));
      const viewport = page.getViewport({ scale: fit });
      const canvas = document.createElement("canvas");
      canvas.width = Math.floor(viewport.width);
      canvas.height = Math.floor(viewport.height);
      const task = page.render({ canvas, viewport });
      job = task;
      await task.promise;
      host.replaceChildren(canvas);
    } catch {
      /* cancelled for a sharper one, or the document was closed */
    }
  };
  onMount(() => {
    const see = new IntersectionObserver((all) => {
      near = all[all.length - 1].isIntersecting;
      if (near) void draw();
      else {
        // Far away: its pixels go, or a long document would fill the phone's memory.
        job?.cancel();
        drawn = 0;
        host.replaceChildren();
      }
    }, { rootMargin: "1500px 0px" });
    see.observe(host);
    // Enlarged: drawn again as sharp as it is now looked at.
    createEffect(on(() => props.scale, () => void draw()));
    onCleanup(() => {
      see.disconnect();
      job?.cancel();
    });
  });
  return <div class="pdf-page" ref={host} data-pdf-page={props.n} style={{ "aspect-ratio": `${1 / shape()}` }} />;
}

export default function PdfView(props: { bytes: Uint8Array<ArrayBuffer> }) {
  const [doc, setDoc] = createSignal<pdfjs.PDFDocumentProxy | null>(null);
  const [shape, setShape] = createSignal(1.414);
  const [failed, setFailed] = createSignal(false);
  const [scale, setScale] = createSignal(1);
  // The worker takes the bytes for itself: a copy, for sharing needs them.
  const task = pdfjs.getDocument({ data: props.bytes.slice() });
  task.promise.then(
    async (d) => {
      const first = (await d.getPage(1)).getViewport({ scale: 1 });
      setShape(first.height / first.width);
      setDoc(d);
    },
  ).catch(() => setFailed(true));
  onCleanup(() => void task.destroy());
  return (
    <Show when={!failed()} fallback={<div class="files-trouble"><p>{t("This PDF could not be shown here (it may be locked). Share it to open it in another app.")}</p></div>}>
      <Show when={doc()} fallback={<div class="muted center"><div class="load-bar" /></div>}>
        {(d) => (
          <Zoomable onScale={setScale}>
            <For each={Array.from({ length: d().numPages }, (_, i) => i + 1)}>{(n) => <Page doc={d()} n={n} scale={scale()} shape={shape()} />}</For>
          </Zoomable>
        )}
      </Show>
    </Show>
  );
}
