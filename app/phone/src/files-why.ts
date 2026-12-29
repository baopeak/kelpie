// Why something with the project's files did not work, in the person's words.
import { t } from "./i18n";

export function whyText(code: string, message?: string): string {
  switch (code) {
    case "offline": return t("You are offline: nothing was done. Try again when the connection is back.");
    case "unknown": return t("The computer did not answer in time. Look again before you repeat it: it may have gone through.");
    case "outside": return t("There is no such file on this computer.");
    case "remote": return t("This session runs on another machine: its files can be opened on the computer only.");
    case "too_long": return t("This file is too large to open on a phone.");
    case "changed": return t("The file keeps changing. Try again in a moment.");
    case "exists": return t("There is something by that name already.");
    case "project": return t("This is the project's own folder, which cannot be deleted from here.");
    case "no_git": return t("This project is not in a Git repository, or Git could not say what changed.");
    default:
      // What only the window on the computer can answer (provider.rs says these two).
      if (message === "the Kelpie app is not open on the computer" || message === "the Kelpie app went away") return t("Kelpie's window is closed on the computer. Open it there, then try again.");
      return message || t("That did not work.");
  }
}
