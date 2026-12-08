import type { SessionInfo } from "./types";

/** Sessions ordinary lists, counts and notifications treat as real work: side questions are scratch sessions of the right panel. */
export const visibleSession = (s: SessionInfo) => !s.side;
export const visibleSessions = (list: readonly SessionInfo[]) => list.filter(visibleSession);
