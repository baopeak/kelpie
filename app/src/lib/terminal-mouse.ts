// Mouse reports xterm sends to a program that reads the mouse (DECSET 1000-1006).

/** A mouse report (SGR or X10 encoding) of the left button, pressed, released or dragged, with Ctrl held. */
export function isCtrlLeftClickReport(data: string): boolean {
  const sgr = /^\x1b\[<(\d+);\d+;\d+[Mm]$/.exec(data);
  const cb = sgr ? Number(sgr[1]) : data.length === 6 && data.startsWith("\x1b[M") ? data.charCodeAt(3) - 32 : -1;
  return cb >= 0 && (cb & 16) !== 0 && (cb & 3) === 0 && (cb & 64) === 0;
}
