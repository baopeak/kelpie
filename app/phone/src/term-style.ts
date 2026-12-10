// Terminal style runs as CSS. Colours are the daemon's encoding: -1 default, 0..255 indexed, and
// 0x1000000 | rgb truecolour. The first 16 indexed colours stay CSS variables so the terminal palette
// is written once in phone.css; the xterm cube and greyscale ramp are computed here.
export interface RunCss {
  color?: string;
  backgroundColor?: string;
  fontWeight?: "700";
  fontStyle?: "italic";
  opacity?: ".6";
  textDecoration?: string;
}

const hex = (n: number) => n.toString(16).padStart(2, "0");
const rgb = (r: number, g: number, b: number) => `#${hex(r)}${hex(g)}${hex(b)}`;

/** An indexed or truecolour colour as CSS; null for the default or a value outside the encoding. */
export function colorCss(color: number): string | null {
  if (color === -1) return null;
  if (color >= 0 && color < 16) return `var(--ansi-${color})`;
  if (color >= 16 && color <= 231) {
    const n = color - 16;
    const level = (v: number) => (v === 0 ? 0 : 55 + v * 40);
    return rgb(level(Math.floor(n / 36)), level(Math.floor(n / 6) % 6), level(n % 6));
  }
  if (color >= 232 && color <= 255) {
    const v = 8 + (color - 232) * 10;
    return rgb(v, v, v);
  }
  if (color >= 0x1000000 && color <= 0x1ffffff) {
    const n = color & 0xffffff;
    return rgb((n >> 16) & 255, (n >> 8) & 255, n & 255);
  }
  return null;
}

/** CSS for one run. Inverse swaps what each position's default means: default foreground is the
 *  terminal foreground, default background its background. */
export function runCss(fg: number, bg: number, attrs: number): RunCss {
  const inverse = (attrs & 16) !== 0;
  const out: RunCss = {};
  if (inverse) {
    out.color = bg === -1 ? "var(--term-bg)" : (colorCss(bg) ?? "var(--term-bg)");
    out.backgroundColor = fg === -1 ? "var(--term-fg)" : (colorCss(fg) ?? "var(--term-fg)");
  } else {
    const color = colorCss(fg);
    if (color) out.color = color;
    const background = colorCss(bg);
    if (background) out.backgroundColor = background;
  }
  if (attrs & 1) out.fontWeight = "700";
  if (attrs & 2) out.opacity = ".6";
  if (attrs & 4) out.fontStyle = "italic";
  const decorations = [];
  if (attrs & 8) decorations.push("underline");
  if (attrs & 32) decorations.push("line-through");
  if (decorations.length) out.textDecoration = decorations.join(" ");
  return out;
}
