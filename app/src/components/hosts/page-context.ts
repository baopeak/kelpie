import type { Accessor, Setter } from "solid-js";
import type { store } from "../../lib/store";

export interface HostsPageCtx {
  trustFor: Accessor<string | null>;
  setTrustFor: Setter<string | null>;
  filesFor: Accessor<string | null>;
  setFilesFor: Setter<string | null>;
  localProject: typeof store.activeProject;
  openInHere: Accessor<boolean>;
  setOpenInHere: Setter<boolean>;
  setSelected: Setter<string | null>;
  openHosts: (which?: "hosts" | "keys" | "known" | "forwards", hostId?: string, opts?: { trust?: boolean }) => void;
}
