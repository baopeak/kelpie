// A page a program serves on the computer (`http://localhost:5173`), opened on the phone: the computer passes it on at an address of its own
// (`mobile/preview.rs`). Where it cannot (over the relay), the page opens in Kelpie's window there.
import { setSheet, type Act } from "./file-sheets";
import { localParts } from "./files";
import { whyText } from "./files-why";
import { t } from "./i18n";
import { askManage, canManage } from "./manage-state";
import { hostOf, openId } from "./phone-state";

/** `there`: what opens the page on the computer instead. */
export async function openLocal(url: string, id: string, there: () => Promise<unknown> = () => openThere(url, id)): Promise<void> {
  const at = localParts(url);
  if (!at || !canManage()) return;
  // A program on another machine is not at this computer's localhost.
  const far = hostOf(id);
  if (far) return void setSheet({ v: "menu", title: t("{url} is on {host}, not on the computer.", { url, host: far }), acts: [] });
  const other: Act = { id: "open-there", label: t("Open in Kelpie on the computer"), run: () => void there() };
  const r = await askManage<{ url: string; open: boolean }>("preview", { port: at.port });
  if (!r.ok) return void setSheet({ v: "menu", title: whyText(r.code, r.message), acts: [other] });
  setSheet({
    v: "link", title: url, href: r.value.url + at.path, go: t("Open on this phone"), other,
    words: r.value.open ? t("Only this phone can open it. It comes over this network without encryption.") : t("Only this phone can open it."),
  });
}

async function openThere(url: string, id: string): Promise<void> {
  const r = await askManage("open_page", { id, url });
  if (!r.ok) setSheet({ v: "menu", title: whyText(r.code, r.message), acts: [] });
}

/** A tap on a local address in a session's text (`data-local`, linked.tsx and terminal-text.tsx). */
export function localTapped(e: MouseEvent): boolean {
  const el = (e.target as Element | null)?.closest?.<HTMLElement>("[data-local]");
  const id = openId();
  if (!el || !id || !getSelection()?.isCollapsed) return false;
  e.preventDefault();
  e.stopPropagation();
  void openLocal(el.dataset.local!, id);
  return true;
}
