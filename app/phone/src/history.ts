// What was sent from the reply box, for the up arrow: this page's memory only (a terminal may have asked for a
// password, and nothing typed on the phone outlives the pairing).
import { Composer } from "../../src/lib/composer-core";
import { KeptHistory, SCREEN_HISTORY_KEY, SCREEN_HISTORY_MAX } from "./compose";

export const history = new Composer();

/** What was typed on the computer's screen from this phone (its keyboard's ↑ and history button): kept in this browser, so that a long prompt
 *  can be sent again another day; never what was typed hidden (a password). Wiped with the drafts when the device is forgotten. */
export const screenHistory = new KeptHistory(SCREEN_HISTORY_KEY, SCREEN_HISTORY_MAX);

/** Forgetting or losing the pairing empties it too: after pairing again in the same tab the up arrow must not recall the earlier text. */
export function forgetHistory() {
  history.clear();
  screenHistory.clear();
}
