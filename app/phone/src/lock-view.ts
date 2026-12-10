// What the lock screen says and offers, from how the lock stands: one short title, one sentence, at most one main button, and small actions that are
// always there. Pure, so each state is tested without a page (lock-view.test.ts); lock-screen.tsx draws it.
import { t } from "./i18n";

/** What the main button does: the passkey's ceremony (`go`), asking the computer (`ask`), or taking that request back (`cancel`). */
export type LockAction = "go" | "ask" | "cancel";

export interface LockViewInput {
  face: string;
  /** A ceremony or a request is under way. */
  asking: boolean;
  connected: boolean;
  /** The computer takes a request for its button from this state (`LockModel.mayAsk`). */
  mayAsk: boolean;
  /** One waits now (`LockModel.asked`). */
  asked: boolean;
  /** Until when the window to set up a passkey stays open, and until when the request waits (this page's clock); null when not said. */
  windowUntil: number | null;
  askedUntil: number | null;
  now: number;
  /** This phone was paired in this page's life, moments ago: setting up its passkey is the pairing's second step. */
  justPaired: boolean;
  /** This phone's key as pairing showed it (`noise.fingerprint`); the computer's dialog shows the same. Null when the pairing is not at hand. */
  fingerprint: string | null;
}

export interface LockView {
  /** "Step 2 of 2" over the title, right after pairing. */
  step: string | null;
  title: string;
  text: string;
  /** The countdown under the text: how long is left to set up the passkey, or how long the request still waits. */
  countdown: string | null;
  main: { action: LockAction; label: string; primary: boolean } | null;
  /** Under the main button, quieter: the way to the passkey while a request waits (`unlock`), or asking the computer when a passkey exists. */
  second: { action: LockAction; label: string } | null;
  /** The small actions at the foot: Reconnect when not connected, and pairing again. */
  reconnect: boolean;
  repair: boolean;
  /** Where the same is done by hand on the computer, in one short line. */
  manual: string | null;
  /** While a request waits: this phone's key, and the line that says to allow only if the computer shows the same. */
  key: { fingerprint: string; hint: string } | null;
}

/** `m:ss` for the seconds left, never below 0:00. */
export function clockLeft(ms: number): string {
  const s = Math.max(0, Math.ceil(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

const MANUAL = () => t("On the computer you can also press \"Reset this phone's lock\" in Kelpie → Settings → Mobile.");

export function lockView(i: LockViewInput): LockView {
  const v: LockView = { step: null, title: "", text: "", countdown: null, main: null, second: null, reconnect: !i.connected, repair: true, manual: null, key: null };
  const key = i.fingerprint ? { fingerprint: i.fingerprint, hint: t("Allow on the computer only if it shows this same key.") } : null;
  const waiting = i.asked && i.askedUntil !== null ? t("Asks for {time} more.", { time: clockLeft(i.askedUntil - i.now) }) : null;
  const askButton = { action: "ask" as const, label: i.asking ? t("Asking…") : t("Ask the computer to allow"), primary: true };
  const cancelButton = { action: "cancel" as const, label: t("Cancel"), primary: false };
  switch (i.face) {
    case "enrol":
      v.step = i.justPaired ? t("Step 2 of 2") : null;
      v.title = i.justPaired ? t("Protect this phone with Face ID") : t("Set up the app lock");
      v.text = t("Kelpie then opens only after Face ID, a fingerprint or the passcode. They stay on this phone.");
      v.countdown = i.windowUntil !== null ? t("{time} left to set it up", { time: clockLeft(i.windowUntil - i.now) }) : null;
      v.main = { action: "go", label: i.asking ? t("Asking…") : t("Set up Face ID"), primary: true };
      break;
    case "unlock":
      v.title = t("Kelpie is locked");
      v.text = t("Verify that it is you to see your sessions.");
      v.main = { action: "go", label: i.asking ? t("Asking…") : t("Unlock"), primary: true };
      if (i.asked) {
        v.countdown = t("Waiting for your computer to allow a new passkey.") + (waiting ? ` ${waiting}` : "");
        v.second = { action: "cancel", label: t("Cancel the request") };
        v.key = key;
      } else if (i.mayAsk) {
        v.second = { action: "ask", label: t("New phone or Face ID reset? Ask the computer") };
      } else {
        v.manual = t("New phone or Face ID reset? Press \"Reset this phone's lock\" in Kelpie → Settings → Mobile on the computer.");
      }
      break;
    case "desktop":
    case "broken":
      if (i.asked) {
        v.title = t("Waiting for your computer…");
        v.text = t("Press Allow in Kelpie on the computer. This phone then goes on to Face ID.");
        v.countdown = waiting;
        v.main = cancelButton;
        v.key = key;
        break;
      }
      v.step = i.justPaired && i.face === "desktop" ? t("Step 2 of 2") : null;
      v.title = i.face === "broken" ? t("Your computer cannot check this passkey") : i.justPaired ? t("Protect this phone with Face ID") : t("Your computer needs to allow this");
      v.text = i.face === "broken"
        ? t("Ask the computer to allow a new one, then set it up here.")
        : t("Setting up the app lock needs a press on the computer, so a copied phone key cannot do it.");
      if (i.mayAsk) {
        v.main = askButton;
        v.manual = MANUAL();
      } else {
        v.manual = t("Press \"Reset this phone's lock\" in Kelpie → Settings → Mobile on the computer, then set it up here within five minutes.");
      }
      break;
    case "closed":
      v.title = t("Reading without a passkey is off");
      v.text = t("Open Kelpie through Tailscale, or change this in Kelpie → Settings → Mobile.");
      break;
    case "no_name":
      v.title = t("A passkey needs a name");
      v.text = t("This phone was paired at an address that is a number. Pair it again at an address with a name.");
      break;
    default:
      v.title = t("Kelpie is locked");
      v.text = t("Reaching your computer. It decides when this opens.");
  }
  return v;
}
