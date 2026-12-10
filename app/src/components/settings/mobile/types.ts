import { daemon } from "../../../lib/ipc";
import type { MobileDevicePage, MobileHostedFields, MobileLockAsk, MobilePairRequest, MobileScreenStatus } from "../../../lib/types";
import type { RelayStatus } from "../mobile-relay-settings";

export type MobilePermission = "read" | "write" | "control";

export interface MobileDevice extends MobileDevicePage {
  id: string;
  name: string;
  permission: MobilePermission;
  kind: "app" | "pwa";
  can_write: boolean;
  created_at: number;
  last_seen: number;
  /** It paired on an HTTPS origin. */
  secure_origin?: boolean;
  /** It turned alerts on (absent below `PHONE_API`). */
  push?: boolean;
  /** Which alerts it chose on the phone, kept while its alerts are off (null: everything; absent below `ALERT_PREFS_API`). */
  alerts?: { kinds: string[] | null; quiet: { from: string; to: string; tz_min: number; needs_you_through: boolean } | null } | null;
  /** Its passkey is on record, it may set up a new one now, it is unlocked now (absent below `LOCK_API`). */
  passkey?: boolean;
  lock_reset?: boolean;
  unlocked?: boolean;
  /** Its record may be given control: the native app, or a browser device paired on a secure origin with its app lock set up and on (absent below `TAKEOVER_API`). */
  may_control?: boolean;
  /** `unverified`: its record was changed outside Kelpie (or the key that checks it is gone): it must be paired again.
   *  `unchecked`: the key that checks it cannot be read right now; nothing is concluded, and it is checked again when it can be. */
  state: "ok" | "unverified" | "unchecked";
  /** How it is connected now and since when, kept current by the `mobile.connection` event (null: not connected; absent below API 36, which does not say). */
  connection?: { route: "relay" | "tailscale" | "lan" | "local"; since: number } | null;
}

/** `mobile.status`; `lan` and `new_store` absent below `HOSTED_API`. */
export interface MobileStatus extends Partial<MobileHostedFields> {
  enabled: boolean;
  running: boolean;
  url: string | null;
  urls: string[];
  error: string | null;
  /** The settings file could not be read: phone access stays off until it is reset (a copy was kept). */
  store_error: string | null;
  ip: string | null;
  port: number;
  tls: boolean;
  cert: string | null;
  key: string | null;
  ips: { ip: string; name: string }[];
  devices: MobileDevice[];
  /** Phones paired with a token before end-to-end encryption: they must be paired again. */
  legacy: { id: string; name: string; created_at: number }[];
  pairing_expires_in: number | null;
  pending: MobilePairRequest[];
  /** Phones not seen for this many days are removed (0: never). */
  dormant_days: number;
  /** Tailscale mode, as the daemon holds it (absent from a daemon older than `TAILSCALE_API`). `origin`: `<name>:8443` while phones can use it. */
  tailscale?: { on: boolean; origin: string | null; to_remove?: boolean };
  /** The phones' app lock, as the daemon applies it (absent below `LOCK_API`). */
  lock?: { on: boolean; idle_s: number; recheck: boolean; plain_read: boolean };
  /** The relay, as the daemon holds it (absent below `RELAY_API`). */
  relay?: RelayStatus;
  /** The screen without Tailscale (absent below `SCREEN_REMOTE_API`). */
  screen?: MobileScreenStatus;
  /** Phones that ask to set up their app lock, oldest first (absent below `LOCK_ASK_API`). */
  lock_asks?: MobileLockAsk[];
  /** This window is the verified Kelpie app: it may approve phones and raise what they may do. */
  app: boolean;
}

/** What Tailscale says now (`mobile.tailscale_status`, which runs its CLI: asked for only while this page is open). */
export interface TailscaleStatus {
  on: boolean;
  state: "not_installed" | "stopped" | "needs_login" | "https_off" | "unreadable" | "no_answer" | "ready";
  fqdn: string | null;
  /** `off` nothing of ours; `ours` published; `missing` the mode is on and the entry was removed; `left_behind` the mode is off and the entry could not be removed; `port_busy` another program holds our local port and the entry could not be removed; `not_listening` the mode is on and Kelpie's listener is not up; `renamed` the entry is under this machine's old Tailscale name; `taken` port 8443 is used by something else; `unknown` it could not be read; `no_answer` it did not answer in time. */
  serve: "off" | "ours" | "missing" | "left_behind" | "port_busy" | "not_listening" | "renamed" | "taken" | "unknown" | "no_answer";
  origin: string | null;
  /** A QR code of the page's address, with no secret. */
  install_qr: string | null;
}

export const mobileStatus = () => daemon<MobileStatus>("mobile.status");

/** What phones did, newest first. `intact` is false when the log's hash chain does not hold: it was edited or damaged. */
export interface MobileAudit {
  entries: { at: number; device: string; action: string; summary: string }[];
  intact: boolean;
}

/** The pairing guide's two steps, for the page phones install from: the app the relay hosts, or this computer's Tailscale origin. */
export type Guide = { via: "hosted" | "tailscale"; step: 1 | 2 };

export type PairingQr = { url: string; qr: string; until: number; tls: boolean; tailscale?: boolean; hosted?: boolean; passkey?: boolean };

