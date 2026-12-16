// Lightweight state for opening the Broadcast Prompt modal with an optional initial draft
// (e.g. handed off from the floating Composer).
import { createSignal } from "solid-js";
import { store } from "./store";

const [draft, setDraft] = createSignal("");

export const broadcastInitialDraft = draft;

export function openBroadcast(initialDraft = "") {
  setDraft(initialDraft);
  store.setOverlay("broadcast");
}

export function clearBroadcastDraft() {
  setDraft("");
}
