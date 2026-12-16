// Lazy-loaded universal file viewers for media/office/data/log/font/archive/database/binary files.
// Imported dynamically from `file-viewer.tsx` so startup bundle size stays small.
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { formatFileSize } from "../lib/file-finder";
import { t } from "../lib/i18n";
import {
  b64ToBytes,
  fileOpenDefault,
  inspectArchive,
  inspectSqlite,
  readArchiveEntry,
  readBytesRange,
  readDocx,
  readFile,
  readXlsx,
  type ArchiveEntryContent,
  type ArchiveListing,
  type DocxDocument,
  type SqliteInspectResult,
  type XlsxWorkbook,
} from "../lib/ipc";
import { isRemote } from "../lib/remote";
import { store } from "../lib/store";
import { parseSubtitles, type SubtitleCue } from "../lib/subtitles";
import type { Project } from "../lib/types";
import {
  detectLogLevel,
  formatCellValue,
  formatHexRows,
  parseAnsiLine,
  parseJsonl,
  stripAnsi,
  stripJsonComments,
  type LogLevel,
} from "../lib/universal-viewers";
import { Icon } from "./icons";
import { LoadBar } from "./load-bar";

const extOf = (path: string) => path.split(".").pop()?.toLowerCase() ?? "";

// ---------- 1. Subtitle Viewer (.srt / .vtt / .ass) ----------

export function SubtitleView(props: { project: Project; path: string }) {
  const [cues, setCues] = createSignal<SubtitleCue[]>([]);
  const [filter, setFilter] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      const f = await readFile(props.project.path, props.path, 4 << 20);
      if (f.binary) setError(t("Binary file — not shown."));
      else setCues(parseSubtitles(f.text ?? "", extOf(props.path)));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  const shown = createMemo(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return cues();
    return cues().filter((c) => c.text.toLowerCase().includes(q) || c.startLabel.includes(q));
  });

  const copyTranscript = () => {
    const text = shown().map((c) => c.text).join("\n");
    void writeText(text).then(() => store.notify(t("Copied")), (e) => store.notify(String(e)));
  };

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={!loading() && !error()}>
        <div class="uv-toolbar">
          <input class="text-input uv-search" placeholder={t("Filter subtitles…")} value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} />
          <span class="uv-stat">{t("{n} cues", { n: shown().length })}</span>
          <button type="button" class="btn-subtle" onClick={copyTranscript}>
            <Icon name="copy" size={12} /> {t("Copy Transcript")}
          </button>
        </div>
        <div class="uv-scroll">
          <table class="uv-table">
            <thead>
              <tr>
                <th style={{ width: "44px" }}>#</th>
                <th style={{ width: "140px" }}>{t("Time")}</th>
                <th>{t("Text")}</th>
              </tr>
            </thead>
            <tbody>
              <For each={shown()} fallback={<tr><td colspan={3} class="muted">{t("No subtitle cues found")}</td></tr>}>
                {(c) => (
                  <tr>
                    <td class="uv-num">{c.index}</td>
                    <td class="uv-mono">{c.startLabel} → {c.endLabel}</td>
                    <td class="uv-pre">{c.text}</td>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
        </div>
      </Show>
    </div>
  );
}

// ---------- 2. JSON / JSONC Tree Viewer ----------

function JsonNode(props: { label: string; value: unknown; path: string; depth: number; expandAll: number; query: string }) {
  const isObj = () => props.value !== null && typeof props.value === "object";
  const isArr = () => Array.isArray(props.value);
  const entries = createMemo(() => {
    if (!isObj()) return [] as [string, unknown][];
    return isArr()
      ? (props.value as unknown[]).map((v, i) => [String(i), v] as [string, unknown])
      : Object.entries(props.value as Record<string, unknown>);
  });
  const [open, setOpen] = createSignal(props.depth < 2);
  createEffect(() => {
    if (props.expandAll > 0) setOpen(true);
    else if (props.expandAll < 0) setOpen(props.depth === 0);
  });

  const matches = createMemo(() => {
    const q = props.query.trim().toLowerCase();
    if (!q) return true;
    if (props.label.toLowerCase().includes(q)) return true;
    if (!isObj()) return String(props.value).toLowerCase().includes(q);
    try {
      return JSON.stringify(props.value).toLowerCase().includes(q);
    } catch {
      return true;
    }
  });

  const copyPath = (e: MouseEvent) => {
    e.stopPropagation();
    void writeText(props.path).then(() => store.notify(t("Copied")), () => {});
  };

  return (
    <Show when={matches()}>
      <div class="jt-node" style={{ "padding-left": props.depth ? "14px" : "0" }}>
        <Show
          when={isObj()}
          fallback={
            <div class="jt-leaf" onClick={copyPath} title={`${props.path} (${t("click to copy path")})`}>
              <Show when={props.label}><span class="jt-key">{props.label}: </span></Show>
              <span class={`jt-val jt-${props.value === null ? "null" : typeof props.value}`}>
                {typeof props.value === "string" ? JSON.stringify(props.value) : String(props.value)}
              </span>
            </div>
          }
        >
          <div class="jt-branch" onClick={() => setOpen(!open())}>
            <span class="jt-caret">{open() ? "▾" : "▸"}</span>
            <Show when={props.label}><span class="jt-key">{props.label}: </span></Show>
            <span class="jt-meta">{isArr() ? `[${entries().length}]` : `{${entries().length}}`}</span>
            <button type="button" class="jt-copy" title={t("Copy JSONPath")} onClick={copyPath}>
              <Icon name="copy" size={11} />
            </button>
          </div>
          <Show when={open()}>
            <For each={entries().slice(0, 500)}>
              {([k, v]) => (
                <JsonNode
                  label={k}
                  value={v}
                  path={isArr() ? `${props.path}[${k}]` : `${props.path}.${k}`}
                  depth={props.depth + 1}
                  expandAll={props.expandAll}
                  query={props.query}
                />
              )}
            </For>
            <Show when={entries().length > 500}>
              <div class="muted" style={{ "padding-left": "16px" }}>
                {t("… and {n} more items (switch to Source to view all)", { n: entries().length - 500 })}
              </div>
            </Show>
          </Show>
        </Show>
      </div>
    </Show>
  );
}

export function JsonTreeView(props: { project: Project; path: string }) {
  const [data, setData] = createSignal<unknown>(undefined);
  const [hasData, setHasData] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [expandTick, setExpandTick] = createSignal(0);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      const f = await readFile(props.project.path, props.path, 4 << 20);
      if (f.binary) {
        setError(t("Binary file — not shown."));
      } else {
        const cleaned = extOf(props.path) === "jsonc" ? stripJsonComments(f.text ?? "") : (f.text ?? "");
        setData(JSON.parse(cleaned));
        setHasData(true);
      }
    } catch (e) {
      setError(t("Invalid JSON: {error}", { error: String(e) }));
    } finally {
      setLoading(false);
    }
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={hasData()}>
        <div class="uv-toolbar">
          <input class="text-input uv-search" placeholder={t("Filter keys or values…")} value={query()} onInput={(e) => setQuery(e.currentTarget.value)} />
          <button type="button" class="btn-subtle" onClick={() => setExpandTick((n) => Math.abs(n) + 1)}>{t("Expand All")}</button>
          <button type="button" class="btn-subtle" onClick={() => setExpandTick((n) => -(Math.abs(n) + 1))}>{t("Collapse All")}</button>
        </div>
        <div class="uv-scroll uv-pad jt-root">
          <JsonNode label="" value={data()} path="$" depth={0} expandAll={expandTick()} query={query()} />
        </div>
      </Show>
    </div>
  );
}

// ---------- 3. JSONL / NDJSON Table Viewer ----------

export function JsonlTableView(props: { project: Project; path: string }) {
  const [table, setTable] = createSignal<ReturnType<typeof parseJsonl> | null>(null);
  const [filter, setFilter] = createSignal("");
  const [selectedRow, setSelectedRow] = createSignal<number | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      const f = await readFile(props.project.path, props.path, 4 << 20);
      if (f.binary) setError(t("Binary file — not shown."));
      else setTable(parseJsonl(f.text ?? "", 1000));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  const filtered = createMemo(() => {
    const tbl = table();
    if (!tbl) return [] as { idx: number; row: Record<string, unknown> }[];
    const q = filter().trim().toLowerCase();
    return tbl.rows
      .map((row, idx) => ({ idx, row }))
      .filter(({ idx }) => !q || (tbl.rawLines[idx] ?? "").toLowerCase().includes(q));
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={table()}>
        {(tbl) => (
          <>
            <div class="uv-toolbar">
              <input class="text-input uv-search" placeholder={t("Filter rows…")} value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} />
              <span class="uv-stat">
                {t("{shown} / {total} rows", { shown: filtered().length, total: tbl().total })}
                {tbl().invalid ? ` · ${t("{n} non-JSON", { n: tbl().invalid })}` : ""}
              </span>
            </div>
            <div class="uv-scroll">
              <table class="uv-table">
                <thead>
                  <tr>
                    <th style={{ width: "44px" }}>#</th>
                    <For each={tbl().columns.slice(0, 24)}>{(c) => <th>{c}</th>}</For>
                  </tr>
                </thead>
                <tbody>
                  <For each={filtered()}>
                    {({ idx, row }) => (
                      <tr class={selectedRow() === idx ? "sel" : ""} onClick={() => setSelectedRow(selectedRow() === idx ? null : idx)}>
                        <td class="uv-num">{idx + 1}</td>
                        <For each={tbl().columns.slice(0, 24)}>
                          {(col) => <td class="uv-cell" title={formatCellValue(row[col])}>{formatCellValue(row[col]).slice(0, 140)}</td>}
                        </For>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </div>
            <Show when={selectedRow() !== null && tbl().rows[selectedRow()!]}>
              <div class="uv-detail">
                <div class="uv-detail-head">
                  <strong>{t("Row #{n}", { n: selectedRow()! + 1 })}</strong>
                  <button type="button" class="icon-btn" onClick={() => setSelectedRow(null)}><Icon name="close" size={12} /></button>
                </div>
                <pre>{JSON.stringify(tbl().rows[selectedRow()!], null, 2)}</pre>
              </div>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}

// ---------- 4. ANSI Log Viewer (.log / .out) ----------

export function AnsiLogView(props: { project: Project; path: string }) {
  const [lines, setLines] = createSignal<{ num: number; raw: string; level: LogLevel }[]>([]);
  const [filter, setFilter] = createSignal("");
  const [level, setLevel] = createSignal<"all" | LogLevel>("all");
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      const f = await readFile(props.project.path, props.path, 4 << 20);
      if (f.binary) setError(t("Binary file — not shown."));
      else {
        const arr = (f.text ?? "").split(/\r?\n/).slice(0, 5000);
        setLines(arr.map((raw, i) => ({ num: i + 1, raw, level: detectLogLevel(raw) })));
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  const shown = createMemo(() => {
    const q = filter().trim().toLowerCase();
    const lv = level();
    return lines().filter((l) => (lv === "all" || l.level === lv) && (!q || stripAnsi(l.raw).toLowerCase().includes(q)));
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={!loading() && !error()}>
        <div class="uv-toolbar">
          <input class="text-input uv-search" placeholder={t("Filter log lines…")} value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} />
          <div class="uv-pills">
            <For each={["all", "error", "warn", "info", "debug"] as const}>
              {(lv) => (
                <button type="button" class={`pf-pill${level() === lv ? " on" : ""}`} onClick={() => setLevel(lv)}>
                  {lv.toUpperCase()}
                </button>
              )}
            </For>
          </div>
          <span class="uv-stat">{t("{n} lines", { n: shown().length })}</span>
        </div>
        <div class="uv-scroll uv-log">
          <For each={shown().slice(0, 2000)}>
            {(l) => (
              <div class={`uv-log-line lv-${l.level}`}>
                <span class="uv-log-num">{l.num}</span>
                <span class="uv-log-text">
                  <For each={parseAnsiLine(l.raw)}>
                    {(seg) => (
                      <span
                        style={{
                          color: seg.fg,
                          "font-weight": seg.bold ? "700" : undefined,
                          opacity: seg.dim ? "0.65" : undefined,
                          "font-style": seg.italic ? "italic" : undefined,
                        }}
                      >
                        {seg.text}
                      </span>
                    )}
                  </For>
                </span>
              </div>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
}

// ---------- 5. Sandboxed HTML Preview (.html / .htm) ----------

export function HtmlPreviewView(props: { project: Project; path: string }) {
  const [html, setHtml] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      const f = await readFile(props.project.path, props.path, 4 << 20);
      if (f.binary) setError(t("Binary file — not shown."));
      else setHtml(f.text ?? "");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={!loading() && !error()}>
        <div class="uv-toolbar">
          <span class="uv-stat">{t("Sandboxed preview (scripts & navigation disabled)")}</span>
          <Show when={!isRemote(props.project)}>
            <button type="button" class="btn-subtle" onClick={() => void fileOpenDefault(props.project.path, props.path)}>
              <Icon name="external" size={12} /> {t("Open in Browser")}
            </button>
          </Show>
        </div>
        <iframe class="uv-iframe" sandbox="" srcdoc={html()} title={props.path} />
      </Show>
    </div>
  );
}

// ---------- 6. Font Specimen Preview (.ttf / .otf / .woff / .woff2) ----------

export function FontPreviewView(props: { project: Project; path: string }) {
  const [family, setFamily] = createSignal<string | null>(null);
  const [sizeText, setSizeText] = createSignal("");
  const [sample, setSample] = createSignal("The quick brown fox jumps over the lazy dog — Tiếng Việt có dấu: ĂÂĐÊÔƠƯ 0123456789");
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    let loadedFace: FontFace | null = null;
    try {
      const f = await readFile(props.project.path, props.path, 20 << 20, true);
      setSizeText(formatFileSize(f.size));
      if (!f.base64) throw new Error("Empty font file");
      const bytes = b64ToBytes(f.base64);
      const fam = `kelpie-font-${Math.random().toString(36).slice(2, 9)}`;
      loadedFace = new FontFace(fam, bytes.buffer as ArrayBuffer);
      await loadedFace.load();
      document.fonts.add(loadedFace);
      setFamily(fam);
    } catch (e) {
      setError(t("Could not render font: {error}", { error: String(e) }));
    } finally {
      setLoading(false);
    }
    onCleanup(() => {
      if (loadedFace) document.fonts.delete(loadedFace);
    });
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={family()}>
        {(fam) => (
          <>
            <div class="uv-toolbar">
              <input class="text-input uv-search" value={sample()} onInput={(e) => setSample(e.currentTarget.value)} />
              <span class="uv-stat">{sizeText()}</span>
            </div>
            <div class="uv-scroll uv-pad uv-font-samples" style={{ "font-family": `"${fam()}", sans-serif` }}>
              <For each={[14, 18, 24, 32, 48, 64]}>
                {(px) => (
                  <div class="uv-font-row">
                    <span class="uv-font-px">{px}px</span>
                    <div style={{ "font-size": `${px}px`, "line-height": 1.3 }}>{sample()}</div>
                  </div>
                )}
              </For>
            </div>
          </>
        )}
      </Show>
    </div>
  );
}

// ---------- 7. Chunked Hex & ASCII Inspector (unknown binaries) ----------

const HEX_PAGE = 16384;

export function HexView(props: { project: Project; path: string }) {
  const [offset, setOffset] = createSignal(0);
  const [totalSize, setTotalSize] = createSignal(0);
  const [bytes, setBytes] = createSignal<Uint8Array>(new Uint8Array());
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  createEffect(() => {
    const off = offset();
    setLoading(true);
    setError("");
    let cancelled = false;
    void readBytesRange(props.project.path, props.path, off, HEX_PAGE)
      .then((res) => {
        if (cancelled) return;
        setTotalSize(res.total_size);
        setBytes(res.bytes_b64 ? b64ToBytes(res.bytes_b64) : new Uint8Array());
      })
      .catch((e) => !cancelled && setError(String(e)))
      .finally(() => !cancelled && setLoading(false));
    onCleanup(() => {
      cancelled = true;
    });
  });

  const rows = createMemo(() => formatHexRows(bytes(), offset()));

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <div class="uv-toolbar">
        <span class="uv-stat">
          {t("Hex Inspector")} · {formatFileSize(totalSize())} · 0x{offset().toString(16).padStart(8, "0")}
        </span>
        <div class="uv-pills">
          <button type="button" class="btn-subtle" disabled={offset() <= 0} onClick={() => setOffset(Math.max(0, offset() - HEX_PAGE))}>
            ← {t("Prev")}
          </button>
          <button type="button" class="btn-subtle" disabled={offset() + HEX_PAGE >= totalSize()} onClick={() => setOffset(offset() + HEX_PAGE)}>
            {t("Next")} →
          </button>
          <Show when={!isRemote(props.project)}>
            <button type="button" class="btn-subtle" onClick={() => void fileOpenDefault(props.project.path, props.path)}>
              <Icon name="external" size={12} /> {t("Open App")}
            </button>
          </Show>
        </div>
      </div>
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <div class="uv-scroll uv-hex">
        <For each={rows()}>
          {(r) => (
            <div class="uv-hex-row">
              <span class="uv-hex-off">{r.offset}</span>
              <span class="uv-hex-bytes">{r.hex}</span>
              <span class="uv-hex-ascii">{r.ascii}</span>
            </div>
          )}
        </For>
      </div>
    </div>
  );
}

// ---------- 8. Archive Inspector (.zip / .jar / .apk / .epub / .tar / .tar.gz) ----------

export function ArchiveView(props: { project: Project; path: string }) {
  const [listing, setListing] = createSignal<ArchiveListing | null>(null);
  const [filter, setFilter] = createSignal("");
  const [preview, setPreview] = createSignal<ArchiveEntryContent | null>(null);
  const [previewErr, setPreviewErr] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      setListing(await inspectArchive(props.project.path, props.path));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  const shown = createMemo(() => {
    const l = listing();
    if (!l) return [];
    const q = filter().trim().toLowerCase();
    return q ? l.entries.filter((e) => e.path.toLowerCase().includes(q)) : l.entries;
  });

  const openEntryPreview = async (entryPath: string) => {
    setPreviewErr("");
    try {
      setPreview(await readArchiveEntry(props.project.path, props.path, entryPath));
    } catch (e) {
      setPreview(null);
      setPreviewErr(String(e));
    }
  };

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={listing()}>
        {(l) => (
          <>
            <div class="uv-toolbar">
              <input class="text-input uv-search" placeholder={t("Filter archive entries…")} value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} />
              <span class="uv-stat">
                {l().kind.toUpperCase()} · {t("{n} entries", { n: l().total_entries })}
                {l().truncated ? ` (${t("showing first 2,000")})` : ""}
              </span>
            </div>
            <div class="uv-split">
              <div class="uv-scroll">
                <table class="uv-table">
                  <thead>
                    <tr>
                      <th>{t("Path")}</th>
                      <th style={{ width: "90px" }}>{t("Size")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={shown()}>
                      {(item) => (
                        <tr
                          class={preview()?.path === item.path ? "sel" : ""}
                          onClick={() => !item.is_dir && void openEntryPreview(item.path)}
                        >
                          <td class="uv-mono">
                            <Icon name={item.is_dir ? "folder" : "files"} size={12} /> {item.path}
                          </td>
                          <td class="uv-num">{item.is_dir ? "—" : formatFileSize(item.size)}</td>
                        </tr>
                      )}
                    </For>
                  </tbody>
                </table>
              </div>
              <Show when={preview() || previewErr()}>
                <div class="uv-detail uv-archive-preview">
                  <div class="uv-detail-head">
                    <strong>{preview()?.path ?? t("Preview")}</strong>
                    <button type="button" class="icon-btn" onClick={() => { setPreview(null); setPreviewErr(""); }}>
                      <Icon name="close" size={12} />
                    </button>
                  </div>
                  <Show when={previewErr()}><div class="muted uv-pad">{previewErr()}</div></Show>
                  <Show when={preview()}>
                    {(p) => (
                      <Show
                        when={!p().binary}
                        fallback={<div class="muted uv-pad">{t("Binary entry ({size}) — cannot preview as text.", { size: formatFileSize(p().size) })}</div>}
                      >
                        <pre>{p().content}</pre>
                      </Show>
                    )}
                  </Show>
                </div>
              </Show>
            </div>
          </>
        )}
      </Show>
    </div>
  );
}

// ---------- 9. Excel Spreadsheet Viewer (.xlsx) ----------

export function XlsxView(props: { project: Project; path: string }) {
  const [wb, setWb] = createSignal<XlsxWorkbook | null>(null);
  const [sheetIdx, setSheetIdx] = createSignal(0);
  const [filter, setFilter] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      setWb(await readXlsx(props.project.path, props.path));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  const activeSheet = () => wb()?.sheets[sheetIdx()] ?? null;
  const rows = createMemo(() => {
    const sh = activeSheet();
    if (!sh) return [];
    const q = filter().trim().toLowerCase();
    const body = sh.rows.slice(1);
    return q ? body.filter((r) => r.some((c) => c.toLowerCase().includes(q))) : body;
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={wb()}>
        {(book) => (
          <>
            <div class="uv-toolbar">
              <div class="uv-pills">
                <For each={book().sheets}>
                  {(sh, i) => (
                    <button type="button" class={`pf-pill${sheetIdx() === i() ? " on" : ""}`} onClick={() => setSheetIdx(i())}>
                      {sh.name}
                    </button>
                  )}
                </For>
              </div>
              <input class="text-input uv-search" placeholder={t("Filter rows…")} value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} />
              <Show when={activeSheet()}>
                {(sh) => <span class="uv-stat">{t("{n} rows", { n: sh().total_rows })}</span>}
              </Show>
            </div>
            <Show when={activeSheet()}>
              {(sh) => (
                <div class="uv-scroll">
                  <table class="uv-table">
                    <thead>
                      <tr>
                        <th style={{ width: "44px" }}>#</th>
                        <For each={sh().rows[0] ?? []}>{(h) => <th>{h}</th>}</For>
                      </tr>
                    </thead>
                    <tbody>
                      <For each={rows()}>
                        {(row, idx) => (
                          <tr>
                            <td class="uv-num">{idx() + 2}</td>
                            <For each={row}>{(cell) => <td class="uv-cell">{cell}</td>}</For>
                          </tr>
                        )}
                      </For>
                    </tbody>
                  </table>
                </div>
              )}
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}

// ---------- 10. Word Document Viewer (.docx) ----------

export function DocxView(props: { project: Project; path: string }) {
  const [doc, setDoc] = createSignal<DocxDocument | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  onMount(async () => {
    try {
      setDoc(await readDocx(props.project.path, props.path));
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={doc()}>
        {(d) => (
          <div class="uv-scroll uv-pad uv-docx">
            <For each={d().blocks}>
              {(b) => (
                <Switch>
                  <Match when={b.kind === "heading"}>
                    <div class={`uv-docx-h h${b.kind === "heading" ? b.level : 1}`}>{b.kind === "heading" ? b.text : ""}</div>
                  </Match>
                  <Match when={b.kind === "list_item"}>
                    <div class="uv-docx-li">• {b.kind === "list_item" ? b.text : ""}</div>
                  </Match>
                  <Match when={b.kind === "table"}>
                    <table class="uv-table uv-docx-tbl">
                      <tbody>
                        <For each={b.kind === "table" ? b.rows : []}>
                          {(row) => (
                            <tr>
                              <For each={row}>{(cell) => <td class="uv-pre">{cell}</td>}</For>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </Match>
                  <Match when={b.kind === "paragraph"}>
                    <p class="uv-docx-p">{b.kind === "paragraph" ? b.text : ""}</p>
                  </Match>
                </Switch>
              )}
            </For>
          </div>
        )}
      </Show>
    </div>
  );
}

// ---------- 11. SQLite Read-Only Browser (.sqlite / .db / .sqlite3) ----------

const SQLITE_PAGE = 100;

export function SqliteView(props: { project: Project; path: string }) {
  const [res, setRes] = createSignal<SqliteInspectResult | null>(null);
  const [table, setTable] = createSignal<string | undefined>(undefined);
  const [offset, setOffset] = createSignal(0);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal("");

  createEffect(() => {
    const tbl = table();
    const off = offset();
    setLoading(true);
    setError("");
    let cancelled = false;
    void inspectSqlite(props.project.path, props.path, tbl, off, SQLITE_PAGE)
      .then((r) => !cancelled && setRes(r))
      .catch((e) => !cancelled && setError(String(e)))
      .finally(() => !cancelled && setLoading(false));
    onCleanup(() => {
      cancelled = true;
    });
  });

  return (
    <div class="uv-wrap">
      <LoadBar when={loading()} />
      <Show when={error()}><div class="muted uv-pad">{error()}</div></Show>
      <Show when={res()}>
        {(r) => (
          <>
            <div class="uv-toolbar">
              <span class="uv-stat">
                SQLite · {formatFileSize(r().header.file_size)}
                {r().header.valid ? ` · ${r().header.encoding} · ${r().header.page_count} × ${r().header.page_size}B` : ""}
              </span>
              <Show when={r().selected_table}>
                <div class="uv-pills">
                  <span class="uv-stat">
                    {r().selected_table} ({r().total_rows ?? r().rows.length})
                  </span>
                  <button type="button" class="btn-subtle" disabled={offset() <= 0} onClick={() => setOffset(Math.max(0, offset() - SQLITE_PAGE))}>
                    ← {t("Prev")}
                  </button>
                  <button
                    type="button"
                    class="btn-subtle"
                    disabled={r().total_rows != null ? offset() + SQLITE_PAGE >= r().total_rows! : r().rows.length < SQLITE_PAGE}
                    onClick={() => setOffset(offset() + SQLITE_PAGE)}
                  >
                    {t("Next")} →
                  </button>
                </div>
              </Show>
            </div>
            <Show when={r().note}><div class="muted uv-pad">{r().note}</div></Show>
            <Show when={r().tables.length > 0}>
              <div class="uv-sqlite-layout">
                <div class="uv-sqlite-tables">
                  <For each={r().tables}>
                    {(name) => (
                      <button
                        type="button"
                        class={`uv-sqlite-tab${r().selected_table === name ? " on" : ""}`}
                        onClick={() => { setTable(name); setOffset(0); }}
                      >
                        {name}
                      </button>
                    )}
                  </For>
                </div>
                <div class="uv-scroll">
                  <table class="uv-table">
                    <thead>
                      <tr>
                        <For each={r().columns}>{(col) => <th>{col}</th>}</For>
                      </tr>
                    </thead>
                    <tbody>
                      <For each={r().rows}>
                        {(row) => (
                          <tr>
                            <For each={row}>{(cell) => <td class="uv-cell">{formatCellValue(cell)}</td>}</For>
                          </tr>
                        )}
                      </For>
                    </tbody>
                  </table>
                </div>
              </div>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}
