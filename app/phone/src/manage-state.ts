// What is open of the managing sheets (manage-sheets.tsx), and how the computer is asked.
import { createSignal } from "solid-js";
import { FILES_API } from "../../src/lib/attention";
import type { FilesAnswer } from "./files";
import { manageAnswer } from "./manage";
import { canType, daemonApi, link } from "./phone-state";

export type Managed = { v: "turns" | "procs"; id: string } | { v: "account"; id: string } | { v: "usage" } | { v: "autos" };
export const [managed, setManaged] = createSignal<Managed | null>(null);
/** It came with the project's files, and needs what typing needs. */
export const canManage = () => canType() && daemonApi() >= FILES_API;

export const askManage = async <T = unknown>(op: string, body: Record<string, unknown> = {}): Promise<FilesAnswer<T>> => manageAnswer<T>(await link.manage(op, body));
