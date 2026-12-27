// Two fingers enlarge what is inside, one moves it, a double tap goes between whole and double size.
import { createSignal, onCleanup, onMount, type JSX } from "solid-js";

const MAX = 8;

export function Zoomable(props: { children: JSX.Element; /** The size it is looked at, once fingers rest. */ onScale?: (scale: number) => void }) {
  let box!: HTMLDivElement;
  const [scale, setScale] = createSignal(1);
  let pinch: { from: number; start: number } | null = null;
  let tapped = 0;
  const apart = (e: TouchEvent) => Math.hypot(e.touches[0].clientX - e.touches[1].clientX, e.touches[0].clientY - e.touches[1].clientY);
  /** To `next`, the point (x, y) of the window staying under the fingers. */
  const to = (next: number, x: number, y: number) => {
    const was = scale();
    const now = Math.min(MAX, Math.max(1, next));
    const r = box.getBoundingClientRect();
    const [px, py] = [x - r.left, y - r.top];
    const [cx, cy] = [(box.scrollLeft + px) / was, (box.scrollTop + py) / was];
    setScale(now);
    box.scrollLeft = cx * now - px;
    box.scrollTop = cy * now - py;
  };
  onMount(() => {
    const start = (e: TouchEvent) => { if (e.touches.length === 2) pinch = { from: apart(e), start: scale() }; };
    const move = (e: TouchEvent) => {
      if (!pinch || e.touches.length !== 2) return;
      e.preventDefault();
      to((pinch.start * apart(e)) / pinch.from, (e.touches[0].clientX + e.touches[1].clientX) / 2, (e.touches[0].clientY + e.touches[1].clientY) / 2);
    };
    const end = (e: TouchEvent) => {
      if (pinch && e.touches.length < 2) {
        pinch = null;
        props.onScale?.(scale());
      }
    };
    const click = (e: MouseEvent) => {
      if (e.timeStamp - tapped < 300) {
        to(scale() > 1 ? 1 : 2, e.clientX, e.clientY);
        props.onScale?.(scale());
        tapped = 0;
      } else tapped = e.timeStamp;
    };
    // Not passive: the page's own zoom must not take the fingers.
    box.addEventListener("touchstart", start, { passive: true });
    box.addEventListener("touchmove", move, { passive: false });
    box.addEventListener("touchend", end);
    box.addEventListener("touchcancel", end);
    box.addEventListener("click", click);
    onCleanup(() => { pinch = null; });
  });
  return <div class="zoomable" ref={box} data-scale={scale()}><div class="zoomed" style={{ width: `${scale() * 100}%` }}>{props.children}</div></div>;
}
