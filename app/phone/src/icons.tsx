// The phone's icons: one stroke style (24 px grid, 2 px round strokes, currentColor), drawn inline so the strict CSP and the
// hosted page's trust model need no image or font from anywhere. Decorative: the button around an icon carries its name.
import type { JSX } from "solid-js";

const PATHS: Record<string, () => JSX.Element> = {
  back: () => <path d="M15 18l-6-6 6-6" />,
  forward: () => <path d="M9 18l6-6-6-6" />,
  minus: () => <path d="M5 12h14" />,
  search: () => <path d="M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM16 16l5 5" />,
  dots: () => <path d="M5 12h.01M12 12h.01M19 12h.01" />,
  plus: () => <path d="M12 5v14M5 12h14" />,
  close: () => <path d="M18 6L6 18M6 6l12 12" />,
  send: () => <path d="M12 19V5M6 11l6-6 6 6" />,
  mouse: () => (
    <>
      <rect x="6" y="3" width="12" height="18" rx="6" />
      <path d="M12 7v4" />
    </>
  ),
  fit: () => <path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" />,
  touch: () => <path d="M9 11V5.5a1.5 1.5 0 0 1 3 0V11m0-1.5a1.5 1.5 0 0 1 3 0V11m0-.5a1.5 1.5 0 0 1 3 0V15a6 6 0 0 1-6 6h-.5a6 6 0 0 1-4.6-2.2L4.5 15.6a1.5 1.5 0 0 1 2.3-1.9L9 16" />,
  gear: () => (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
    </>
  ),
  lock: () => (
    <>
      <rect x="4" y="11" width="16" height="10" rx="2.5" />
      <path d="M8 11V8a4 4 0 0 1 8 0v3" />
    </>
  ),
  monitor: () => (
    <>
      <rect x="3" y="4" width="18" height="12" rx="2" />
      <path d="M8 20h8M12 16v4" />
    </>
  ),
  globe: () => (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18" />
    </>
  ),
  // Session states: an exclamation mark for "needs you", a pulse for "working", a check for "done", a moon for "idle", a square for "stopped".
  needs: () => <path d="M12 7v6M12 17h.01" />,
  working: () => <path d="M3 12h4l3-7 4 14 3-7h4" />,
  done: () => <path d="M6 12.5l4 4 8-9" />,
  idle: () => <path d="M17 14.5A6 6 0 0 1 9.5 7a6 6 0 1 0 7.5 7.5z" />,
  stopped: () => <rect x="8" y="8" width="8" height="8" rx="1.5" />,
  alert: () => (
    <>
      <path d="M10.3 4.2L2.6 18a2 2 0 0 0 1.7 3h15.4a2 2 0 0 0 1.7-3L13.7 4.2a2 2 0 0 0-3.4 0z" />
      <path d="M12 10v4M12 17.5h.01" />
    </>
  ),
  offline: () => (
    <>
      <path d="M2 8.8a15 15 0 0 1 4.2-2.6M10.7 5.1A15 15 0 0 1 22 8.8M5 12.5a10 10 0 0 1 4.3-2.3M15.5 10.6A10 10 0 0 1 19 12.5M8.5 16a5 5 0 0 1 7 0M12 20h.01" />
      <path d="M3 3l18 18" />
    </>
  ),
  refresh: () => <path d="M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5" />,
  bolt: () => <path d="M13 2L4 14h7l-1 8 9-12h-7l1-8z" />,
  command: () => <path d="M18 3a3 3 0 0 0-3 3v12a3 3 0 0 0 3 3 3 3 0 0 0 3-3 3 3 0 0 0-3-3H6a3 3 0 0 0-3 3 3 3 0 0 0 3 3 3 3 0 0 0 3-3V6a3 3 0 0 0-3-3 3 3 0 0 0-3 3 3 3 0 0 0 3 3h12a3 3 0 0 0 3-3 3 3 0 0 0-3-3z" />,
  info: () => (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 11v5M12 8h.01" />
    </>
  ),
  menu: () => <path d="M4 7h16M4 12h16M4 17h16" />,
  mic: () => (
    <>
      <rect x="9" y="3" width="6" height="11" rx="3" />
      <path d="M5 11a7 7 0 0 0 14 0M12 18v3" />
    </>
  ),
  history: () => <path d="M3 12a9 9 0 1 0 3-6.7M3 4v4h4M12 8v4l3 2" />,
  copy: () => (
    <>
      <rect x="8" y="8" width="12" height="12" rx="2.5" />
      <path d="M16 8V6.5A2.5 2.5 0 0 0 13.5 4h-7A2.5 2.5 0 0 0 4 6.5v7A2.5 2.5 0 0 0 6.5 16H8" />
    </>
  ),
  image: () => (
    <>
      <rect x="3" y="5" width="18" height="14" rx="2.5" />
      <path d="M4 17l5-5 4 4 2.5-2.5L20 18M15.5 9.5h.01" />
    </>
  ),
  paste: () => (
    <>
      <rect x="6" y="4" width="12" height="17" rx="2" />
      <path d="M9 4V3h6v1M9 10h6M9 14h6" />
    </>
  ),
  edit: () => <path d="M4 20h4L19 9l-4-4L4 16v4zM13.5 6.5l4 4" />,
  newline: () => <path d="M19 5v6a3 3 0 0 1-3 3H6M10 10l-4 4 4 4" />,
  keyboard: () => (
    <>
      <rect x="2.5" y="6" width="19" height="12" rx="2" />
      <path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M8 14h8" />
    </>
  ),
  keyboardDown: () => (
    <>
      <rect x="2.5" y="4" width="19" height="11" rx="2" />
      <path d="M6 8h.01M10 8h.01M14 8h.01M18 8h.01M8 11.5h8M9 18l3 3 3-3" />
    </>
  ),
  chevronDown: () => <path d="M6 9l6 6 6-6" />,
  chevronUp: () => <path d="M18 15l-6-6-6 6" />,
  folder: () => <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />,
  folderOpen: () => <path d="M3 18V7a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v1M3 18l2.6-7a1.5 1.5 0 0 1 1.4-1h13.5a1 1 0 0 1 .95 1.3L19.4 18a1.5 1.5 0 0 1-1.4 1H4a1 1 0 0 1-1-1z" />,
  file: () => <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5" />,
  stop: () => <rect x="6" y="6" width="12" height="12" rx="2" />,
};

export type IconName = "back" | "forward" | "minus" | "search" | "dots" | "plus" | "close" | "gear" | "lock" | "monitor" | "globe" | "needs" | "working" | "done" | "idle" | "stopped" | "alert" | "offline" | "info" | "refresh" | "bolt" | "command" | "menu" | "keyboard" | "keyboardDown" | "chevronDown" | "chevronUp" | "folder" | "folderOpen" | "file" | "stop" | "mic" | "history" | "paste" | "image" | "copy" | "edit" | "newline" | "send" | "mouse" | "fit" | "touch";

export function Icon(props: { name: IconName; size?: number; class?: string }): JSX.Element {
  return (
    <svg class={props.class ? `ic ${props.class}` : "ic"} viewBox="0 0 24 24" width={props.size ?? 22} height={props.size ?? 22} aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      {PATHS[props.name]()}
    </svg>
  );
}
