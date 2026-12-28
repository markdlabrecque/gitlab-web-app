import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Kind = "project" | "group" | "issue" | "merge_request";

export interface Hit {
  kind: Kind;
  id: number;
  iid: number | null;
  title: string;
  namespace: string;
  state: string;
  archived: boolean;
}

export interface Status {
  phase: "setup" | "syncing" | "idle" | "offline" | "failed";
  message: string;
  items: number;
}

export const search = (query: string) => invoke<Hit[]>("search", { query });
export const openItem = (hit: Hit, page?: string) =>
  invoke<void>("open_item", { kind: hit.kind, id: hit.id, page });
export const hidePalette = () => invoke<void>("hide_palette");
export const getStatus = () => invoke<Status>("get_status");
export const getSettings = () => invoke<{ url: string | null }>("get_settings");
export const saveSettings = (url: string, token: string) =>
  invoke<void>("save_settings", { url, token });
export const resync = () => invoke<void>("resync");
export const onStatus = (handler: (status: Status) => void) =>
  listen<Status>("status", (event) => handler(event.payload));
/** Fires each time the palette is shown, unlike window focus, which also changes with other apps. */
export const onOpened = (handler: () => void) => listen("opened", handler);
